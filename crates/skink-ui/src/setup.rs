//! `skink --setup` and `:setup`: make Skink git's editor and difftool, and
//! the editor other programs start (`$VISUAL`, `$EDITOR`: Ctrl-G in Claude
//! Code, Codex, Antigravity, OpenCode and pi, `gh`, `crontab -e`). A group is
//! planned as a list of changes, shown, and only then applied.

use crate::App;
use crate::picker::{Item, Target};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    Git,
    Editor,
}

impl Group {
    pub const ALL: [Group; 2] = [Group::Git, Group::Editor];

    pub fn name(self) -> &'static str {
        match self {
            Group::Git => "git",
            Group::Editor => "editor",
        }
    }

    pub fn from_name(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|g| g.name() == s)
    }
}

/// One thing to change, and what is there now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub what: String,
    pub from: Option<String>,
    pub to: String,
    edit: Edit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Edit {
    /// A key of the user's git config.
    Git(&'static str),
    /// Lines between [`BEGIN`] and [`END`] in a shell start-up file.
    Block(PathBuf),
    /// A Windows user environment variable.
    UserVar(&'static str),
}

impl std::fmt::Display for Change {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let from = self.from.as_deref().unwrap_or("not set");
        write!(
            f,
            "{}: {from} -> {}",
            self.what,
            self.to.replace('\n', "; ")
        )
    }
}

const BEGIN: &str = "# >>> skink editor >>>";
const END: &str = "# <<< skink editor <<<";

/// What a command line starts, without its folder and `.exe`.
fn program(cmd: &str) -> String {
    let cmd = cmd.trim();
    let first = match cmd.strip_prefix(['"', '\'']) {
        Some(rest) => rest.split(['"', '\'']).next().unwrap_or(rest),
        None => cmd.split_whitespace().next().unwrap_or(""),
    };
    let name = first.rsplit(['/', '\\']).next().unwrap_or(first);
    name.strip_suffix(".exe").unwrap_or(name).to_owned()
}

pub fn is_skink(cmd: &str) -> bool {
    program(cmd) == "skink"
}

/// How other programs start Skink: by name when it is on PATH.
fn skink_command() -> Result<String, String> {
    if skink_lsp::find_in_path("skink").is_some() {
        return Ok("skink".into());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let exe = exe.to_string_lossy().replace('\\', "/");
    if exe.contains(['"', '\'', '$', '`']) {
        return Err(format!(
            "{exe} cannot be used in a command; put skink on PATH"
        ));
    }
    Ok(match exe.contains(char::is_whitespace) {
        true => format!("\"{exe}\""),
        false => exe,
    })
}

// ---- git -------------------------------------------------------------------

const GIT_KEYS: &[(&str, &str)] = &[
    ("core.editor", "{skink}"),
    ("diff.tool", "skink"),
    (
        "difftool.skink.cmd",
        "{skink} --diff \"$LOCAL\" \"$REMOTE\"",
    ),
];

/// `git config` on the user's file (tests: `file`).
fn git_config(file: Option<&Path>, args: &[&str]) -> Result<String, String> {
    if cfg!(test) && file.is_none() {
        return Err("tests never touch the user's git config".into());
    }
    let mut cmd = Command::new("git");
    cmd.arg("config");
    match file {
        Some(f) => cmd.arg("--file").arg(f),
        None => cmd.arg("--global"),
    };
    let out = cmd
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("git: {e}"))?;
    match out.status.code() {
        Some(0) => Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned()),
        // `--get` of a key that is not set.
        Some(1) if args.first() == Some(&"--get") => Ok(String::new()),
        _ => Err(String::from_utf8_lossy(&out.stderr).trim().to_owned()),
    }
}

fn git_changes(file: Option<&Path>, skink: &str) -> Result<Vec<Change>, String> {
    let mut out = Vec::new();
    for (key, to) in GIT_KEYS {
        let now = git_config(file, &["--get", key])?;
        let to = to.replace("{skink}", skink);
        // `skink --scratch` or a full path is as good.
        if now == to || (*key == "core.editor" && is_skink(&now)) {
            continue;
        }
        out.push(Change {
            what: (*key).into(),
            from: (!now.is_empty()).then_some(now),
            to,
            edit: Edit::Git(key),
        });
    }
    Ok(out)
}

// ---- $VISUAL and $EDITOR ---------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shell {
    Zsh,
    Bash,
    Fish,
    Pwsh,
}

const SHELLS: &[(&str, Shell)] = &[
    ("zsh", Shell::Zsh),
    ("bash", Shell::Bash),
    ("fish", Shell::Fish),
    ("pwsh", Shell::Pwsh),
    ("powershell", Shell::Pwsh),
];

/// Where the environment of new programs is set.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Place {
    /// Windows: the user's environment, for every shell.
    User,
    File(Shell, PathBuf),
}

pub type Var<'a> = &'a dyn Fn(&str) -> Option<String>;

fn place(os: &str, home: &Path, var: Var) -> Result<Place, String> {
    if os == "windows" {
        return Ok(Place::User);
    }
    let name = program(&var("SHELL").unwrap_or_default());
    let Some((_, shell)) = SHELLS.iter().find(|s| s.0 == name) else {
        return Err(format!(
            "Skink does not know where the shell \"{name}\" keeps its settings; add this to its start-up file: {}",
            lines(Shell::Bash, "skink").replace('\n', "; ")
        ));
    };
    let dir = |v: &str, or: PathBuf| var(v).filter(|d| !d.is_empty()).map_or(or, PathBuf::from);
    let config = dir("XDG_CONFIG_HOME", home.join(".config"));
    let file = match shell {
        Shell::Zsh => dir("ZDOTDIR", home.into()).join(".zshrc"),
        // Terminals on a Mac start login shells.
        Shell::Bash if os == "macos" => home.join(".bash_profile"),
        Shell::Bash => home.join(".bashrc"),
        Shell::Fish => config.join("fish/conf.d/skink-editor.fish"),
        Shell::Pwsh => config.join("powershell/profile.ps1"),
    };
    Ok(Place::File(*shell, file))
}

/// The lines that set both variables.
fn lines(shell: Shell, skink: &str) -> String {
    VARS.map(|v| match shell {
        Shell::Zsh | Shell::Bash => format!("export {v}='{skink}'"),
        Shell::Fish => format!("set -gx {v} '{skink}'"),
        Shell::Pwsh => format!("$env:{v} = '{skink}'"),
    })
    .join("\n")
}

const VARS: [&str; 2] = ["VISUAL", "EDITOR"];

/// `text` without Skink's block.
fn without_block(text: &str) -> String {
    let Some((head, rest)) = text.split_once(BEGIN) else {
        return text.to_owned();
    };
    let Some((_, tail)) = rest.split_once(END) else {
        return text.to_owned();
    };
    format!("{head}{}", tail.strip_prefix('\n').unwrap_or(tail))
}

/// `text` with Skink's block last, once.
fn with_block(text: &str, lines: &str) -> String {
    let mut out = without_block(text);
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(&format!("{BEGIN}\n{lines}\n{END}\n"));
    out
}

fn read(file: &Path) -> Result<String, String> {
    match std::fs::read_to_string(file) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        r => r.map_err(|e| format!("{}: {e}", file.display())),
    }
}

fn editor_changes(place: &Place, skink: &str, var: Var) -> Result<Vec<Change>, String> {
    let now = |v: &str| var(v).filter(|s| !s.is_empty());
    match place {
        Place::User => Ok(VARS
            .into_iter()
            .filter(|v| now(v).as_deref() != Some(skink))
            .map(|v| Change {
                what: v.into(),
                from: now(v),
                to: skink.into(),
                edit: Edit::UserVar(v),
            })
            .collect()),
        Place::File(shell, file) => {
            let to = lines(*shell, skink);
            let text = read(file)?;
            if text.contains(&format!("{BEGIN}\n{to}\n{END}")) {
                return Ok(Vec::new());
            }
            let from = VARS
                .iter()
                .filter_map(|v| Some(format!("{v} is {}", now(v)?)))
                .collect::<Vec<_>>()
                .join(", ");
            Ok(vec![Change {
                what: file.display().to_string(),
                from: (!from.is_empty()).then_some(from),
                to,
                edit: Edit::Block(file.clone()),
            }])
        }
    }
}

// ---- both ------------------------------------------------------------------

fn env(k: &str) -> Option<String> {
    std::env::var(k).ok()
}

fn home() -> Result<PathBuf, String> {
    env("HOME")
        .or_else(|| env("USERPROFILE"))
        .map(PathBuf::from)
        .ok_or_else(|| "no home folder".into())
}

/// What `group` would change (empty: all set).
pub fn plan(group: Group) -> Result<Vec<Change>, String> {
    let skink = skink_command()?;
    match group {
        Group::Git => git_changes(None, &skink),
        Group::Editor => {
            let place = place(std::env::consts::OS, &home()?, &env)?;
            editor_changes(&place, &skink, &env)
        }
    }
}

fn apply_to(c: &Change, git_file: Option<&Path>) -> Result<(), String> {
    match &c.edit {
        Edit::Git(key) => git_config(git_file, &[key, &c.to]).map(drop),
        Edit::Block(file) => {
            // Dotfiles are often links: write what they point to.
            let file = std::fs::canonicalize(file).unwrap_or_else(|_| file.clone());
            let text = with_block(&read(&file)?, &c.to);
            let dir = file.parent().unwrap_or(Path::new("."));
            std::fs::create_dir_all(dir)
                .and_then(|()| std::fs::write(&file, text))
                .map_err(|e| format!("{}: {e}", file.display()))
        }
        Edit::UserVar(name) => match Command::new("setx").args([name, c.to.as_str()]).output() {
            Ok(o) if o.status.success() => Ok(()),
            Ok(o) => Err(String::from_utf8_lossy(&o.stderr).trim().to_owned()),
            Err(e) => Err(format!("setx: {e}")),
        },
    }
}

/// What to do once `group` is applied.
fn after(group: Group) -> &'static str {
    match group {
        Group::Git => "git commit and git difftool now open Skink",
        Group::Editor => "open a new terminal for other programs to use Skink",
    }
}

/// The lines that make Skink the editor in the shell this runs in.
pub fn export_line() -> String {
    let shell = match home().and_then(|h| place(std::env::consts::OS, &h, &env)) {
        Ok(Place::File(s, _)) => s,
        Ok(Place::User) => Shell::Pwsh,
        Err(_) => Shell::Bash,
    };
    let skink = skink_command().unwrap_or_else(|_| "skink".into());
    lines(shell, &skink).replace('\n', "; ")
}

/// `skink --setup [git|editor] [-y]`; the exit code.
pub fn main(args: &[String]) -> u8 {
    let mut groups = Vec::new();
    let mut yes = false;
    for a in args {
        match (a.as_str(), Group::from_name(a)) {
            ("-y" | "--yes", _) => yes = true,
            (_, Some(g)) => groups.push(g),
            _ => {
                eprintln!("skink: --setup takes git, editor and -y, not {a}");
                return 2;
            }
        }
    }
    if groups.is_empty() {
        groups = Group::ALL.to_vec();
    }
    let mut code = 0;
    for g in groups {
        if let Err(e) = run(g, yes) {
            eprintln!("skink: {}: {e}", g.name());
            code = 1;
        }
    }
    code
}

fn run(g: Group, yes: bool) -> Result<(), String> {
    use std::io::IsTerminal;
    let changes = plan(g)?;
    if changes.is_empty() {
        println!("{}: already set up", g.name());
        return Ok(());
    }
    println!("{}: this will change", g.name());
    for c in &changes {
        println!("  {c}");
    }
    if !yes {
        if !std::io::stdin().is_terminal() {
            return Err("nothing changed; add -y to apply".into());
        }
        print!("Apply? [y/N] ");
        let _ = std::io::stdout().flush();
        let mut answer = String::new();
        std::io::stdin()
            .read_line(&mut answer)
            .map_err(|e| e.to_string())?;
        if !matches!(answer.trim(), "y" | "Y" | "yes") {
            println!("nothing changed");
            return Ok(());
        }
    }
    for c in &changes {
        apply_to(c, None)?;
    }
    println!("{}: done; {}", g.name(), after(g));
    if g == Group::Editor {
        println!("  for this terminal: {}", export_line());
    }
    Ok(())
}

impl App {
    /// The changes of `g`, to apply all at once or one by one.
    pub(crate) fn open_setup_plan(&mut self, g: Group) {
        let changes = match plan(g) {
            Ok(c) if c.is_empty() => {
                self.doc.editor.message = Some(format!("Already set up: {}", after(g)));
                return;
            }
            Ok(c) => c,
            Err(e) => {
                self.doc.editor.message = Some(e);
                return;
            }
        };
        let item = |label: String, detail: String, what: &str| Item {
            label,
            detail,
            tag: "",
            target: Target::Command(format!("setup apply {} {what}", g.name())),
        };
        let mut items = vec![item("Apply all of these".into(), String::new(), "")];
        items.extend(changes.iter().map(|c| {
            let from = c.from.as_deref().unwrap_or("not set");
            item(
                format!("{} = {}", c.what, c.to.replace('\n', "; ")),
                format!("now: {from}"),
                &c.what,
            )
        }));
        self.open_choices("Enter changes this (Esc changes nothing)", items);
    }

    /// `:setup apply GROUP [WHAT]`
    pub(crate) fn apply_setup(&mut self, g: Group, what: &str) {
        let done = plan(g).and_then(|all| {
            all.iter()
                .filter(|c| what.is_empty() || c.what == what)
                .try_for_each(|c| apply_to(c, None))
        });
        self.doc.editor.message = Some(match done {
            Ok(()) => format!("Done: {}", after(g)),
            Err(e) => e,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_that_start_skink() {
        for (cmd, want) in [
            ("skink", true),
            ("/usr/bin/skink --scratch", true),
            ("\"C:/Program Files/Skink/skink.exe\"", true),
            ("vim", false),
            ("skinkish", false),
            ("", false),
        ] {
            assert_eq!(is_skink(cmd), want, "{cmd}");
        }
    }

    #[test]
    fn each_shell_has_its_file() {
        type Env = &'static [(&'static str, &'static str)];
        let cases: &[(&str, Env, Option<&str>)] = &[
            ("linux", &[("SHELL", "/bin/zsh")], Some("/h/.zshrc")),
            (
                "linux",
                &[("SHELL", "/bin/zsh"), ("ZDOTDIR", "/z")],
                Some("/z/.zshrc"),
            ),
            ("linux", &[("SHELL", "/bin/bash")], Some("/h/.bashrc")),
            ("macos", &[("SHELL", "/bin/bash")], Some("/h/.bash_profile")),
            (
                "macos",
                &[("SHELL", "/opt/homebrew/bin/fish")],
                Some("/h/.config/fish/conf.d/skink-editor.fish"),
            ),
            (
                "linux",
                &[("SHELL", "/usr/bin/pwsh")],
                Some("/h/.config/powershell/profile.ps1"),
            ),
            ("linux", &[("SHELL", "/bin/tcsh")], None),
            ("linux", &[], None),
        ];
        for (os, vars, want) in cases {
            let var = |k: &str| vars.iter().find(|v| v.0 == k).map(|v| v.1.to_owned());
            let got = place(os, Path::new("/h"), &var);
            match (got, want) {
                (Ok(Place::File(_, f)), Some(w)) => assert_eq!(f, Path::new(w)),
                (Err(e), None) => assert!(e.contains("export VISUAL='skink'"), "{e}"),
                (got, want) => panic!("{os} {vars:?}: {got:?}, not {want:?}"),
            }
        }
        assert_eq!(
            place("windows", Path::new("/h"), &|_| None),
            Ok(Place::User)
        );
    }

    #[test]
    fn the_block_is_added_once_and_the_rest_of_the_file_stays() {
        for (text, kept) in [
            ("", ""),
            ("alias a=b", "alias a=b\n"),
            ("export EDITOR=vim\n", "export EDITOR=vim\n"),
        ] {
            let once = with_block(text, "export VISUAL='skink'");
            assert_eq!(
                once,
                format!("{kept}{BEGIN}\nexport VISUAL='skink'\n{END}\n")
            );
            // A second run replaces the block, also in the middle of a file.
            let again = with_block(&format!("{once}tail\n"), "x");
            assert_eq!(again, format!("{kept}tail\n{BEGIN}\nx\n{END}\n"));
        }
        // A cut-off block is not guessed at.
        let cut = format!("a\n{BEGIN}\nb\n");
        assert!(with_block(&cut, "x").starts_with(&cut));
    }

    #[test]
    fn editor_setup_is_written_once() {
        let dir = std::env::temp_dir().join(format!("skink-setup-{}", std::process::id()));
        let file = dir.join("conf.d/x.fish");
        let place = Place::File(Shell::Fish, file.clone());
        let var = |k: &str| (k == "EDITOR").then(|| "nano".to_owned());
        let plan = editor_changes(&place, "skink", &var).unwrap();
        assert_eq!(plan[0].from.as_deref(), Some("EDITOR is nano"));
        assert!(!file.exists(), "planning changes nothing");
        apply_to(&plan[0], None).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("set -gx VISUAL 'skink'\nset -gx EDITOR 'skink'"));
        assert_eq!(editor_changes(&place, "skink", &var), Ok(Vec::new()));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn git_setup_shows_what_it_replaces_and_is_done_once() {
        let dir = std::env::temp_dir().join(format!("skink-setupgit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("gitconfig");
        std::fs::write(&file, "[core]\n\teditor = vim\n").unwrap();
        let plan = git_changes(Some(&file), "skink").unwrap();
        let shown: Vec<String> = plan.iter().map(Change::to_string).collect();
        assert_eq!(
            shown,
            [
                "core.editor: vim -> skink",
                "diff.tool: not set -> skink",
                "difftool.skink.cmd: not set -> skink --diff \"$LOCAL\" \"$REMOTE\"",
            ]
        );
        for c in &plan {
            apply_to(c, Some(&file)).unwrap();
        }
        assert_eq!(git_changes(Some(&file), "skink"), Ok(Vec::new()));
        // Another way to start Skink is left alone.
        git_config(Some(&file), &["core.editor", "/opt/skink --scratch"]).unwrap();
        assert_eq!(git_changes(Some(&file), "skink"), Ok(Vec::new()));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
