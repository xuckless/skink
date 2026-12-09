//! Icons in three sets: Nerd Font glyphs (https://www.nerdfonts.com, glyph
//! codepoints are public), plain Unicode symbols that any modern font has,
//! and ASCII. The font is the terminal's: a TUI cannot ship one, so Nerd is
//! only picked where the glyphs are known to show. `SKINK_ICONS` or the
//! `"icons"` setting (nerd, unicode, ascii) overrides that.

use std::path::Path;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum IconSet {
    /// Needs a Nerd Font in the terminal.
    Nerd,
    /// Symbols every modern font has.
    Unicode,
    Ascii,
}

impl IconSet {
    pub fn auto() -> Self {
        detect(&|k| std::env::var(k).ok(), &|| {
            nerd_font_installed(&skink_config::font_dirs())
        })
    }

    fn pick(self, nerd: &'static str, unicode: &'static str, ascii: &'static str) -> &'static str {
        match self {
            IconSet::Nerd => nerd,
            IconSet::Unicode => unicode,
            IconSet::Ascii => ascii,
        }
    }

    pub fn folder(self, open: bool) -> &'static str {
        if open {
            self.pick("\u{f07c}", "▾", "v")
        } else {
            self.pick("\u{f07b}", "▸", ">")
        }
    }

    /// Powerline-style rounded pill ends and arrow separators.
    pub fn pill_left(self) -> &'static str {
        self.pick("\u{e0b6}", "", "")
    }
    pub fn pill_right(self) -> &'static str {
        self.pick("\u{e0b4}", "", "")
    }
    pub fn branch(self) -> &'static str {
        self.pick("\u{e0a0}", "git:", "git:")
    }
    pub fn dirty(self) -> &'static str {
        self.pick("\u{f111}", "●", "*")
    }
    pub fn check(self) -> &'static str {
        self.pick("\u{f00c}", "✓", "ok")
    }
    pub fn error(self) -> &'static str {
        self.pick("\u{f057}", "✕", "E")
    }
    pub fn warning(self) -> &'static str {
        self.pick("\u{f071}", "▲", "W")
    }
    pub fn info(self) -> &'static str {
        self.pick("\u{f05a}", "ℹ", "i")
    }
    /// Code actions available on this line.
    /// Debugger: a breakpoint the adapter bound (or not yet asked about).
    pub fn breakpoint(self) -> &'static str {
        self.pick("\u{25cf}", "●", "B")
    }
    /// A breakpoint with a condition or hit count.
    pub fn breakpoint_cond(self) -> &'static str {
        self.pick("\u{25c6}", "◆", "C")
    }
    /// A logpoint (logs instead of stopping).
    pub fn logpoint(self) -> &'static str {
        self.pick("\u{25c7}", "◇", "L")
    }
    /// A breakpoint the adapter could not bind.
    pub fn breakpoint_off(self) -> &'static str {
        self.pick("\u{25cb}", "○", "b")
    }
    /// The line the debugger is stopped at.
    pub fn stopped(self) -> &'static str {
        self.pick("\u{25b6}", "▶", "@")
    }
    pub fn bulb(self) -> &'static str {
        self.pick("\u{f0eb}", "*", "*")
    }
    pub fn pin(self) -> &'static str {
        self.pick("\u{f08d}", "◉", "^")
    }
    pub fn terminal(self) -> &'static str {
        self.pick("\u{f120}", "❯", "$")
    }
    pub fn lock(self) -> &'static str {
        self.pick("\u{f023}", "ro", "ro")
    }
    /// Gutter mark of a closed fold.
    pub fn folded(self) -> &'static str {
        self.pick("\u{25b8}", "▸", ">")
    }
    /// Gutter mark of a line that starts a foldable block.
    pub fn foldable(self) -> &'static str {
        self.pick("\u{25be}", "▾", "v")
    }
    pub fn guide(self) -> &'static str {
        self.pick("\u{2502}", "│", "|")
    }
    /// A space and a tab, when whitespace is shown.
    pub fn space(self) -> &'static str {
        self.pick("·", "·", ".")
    }
    pub fn tab(self) -> &'static str {
        self.pick("→", "→", ">")
    }

    /// Icon for a file, by name then extension.
    pub fn file(self, path: &Path) -> &'static str {
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        let nerd = match (name, ext) {
            ("Cargo.toml" | "Cargo.lock", _) => "\u{e7a8}",
            ("README.md" | "README", _) => "\u{f48a}",
            ("LICENSE" | "LICENSE-MIT" | "LICENSE-APACHE", _) => "\u{f0219}",
            (".gitignore" | ".gitattributes", _) => "\u{e702}",
            ("Dockerfile", _) => "\u{f308}",
            (_, "rs") => "\u{e7a8}",
            (_, "py") => "\u{e73c}",
            (_, "js" | "mjs" | "cjs" | "jsx") => "\u{e74e}",
            (_, "ts" | "tsx") => "\u{e628}",
            (_, "go") => "\u{e627}",
            (_, "zig") => "\u{e6a9}",
            (_, "json") => "\u{e60b}",
            (_, "toml" | "yaml" | "yml" | "ini" | "conf") => "\u{e615}",
            (_, "md" | "markdown") => "\u{e609}",
            (_, "html" | "htm") => "\u{e736}",
            (_, "css" | "scss") => "\u{e749}",
            (_, "sh" | "bash" | "zsh") => "\u{f489}",
            (_, "lock") => "\u{f023}",
            (_, "png" | "jpg" | "jpeg" | "gif" | "svg" | "webp" | "ico") => "\u{f1c5}",
            (_, "c" | "h") => "\u{e61e}",
            (_, "cpp" | "cc" | "hpp") => "\u{e61d}",
            _ => "\u{f15b}",
        };
        self.pick(nerd, "·", "-")
    }
}

/// The set to use, from the environment (`var`) and the installed fonts
/// (`font`, only asked when the environment does not settle it).
fn detect(var: &dyn Fn(&str) -> Option<String>, font: &dyn Fn() -> bool) -> IconSet {
    let get = |k: &str| var(k).unwrap_or_default().to_lowercase();
    match get("SKINK_ICONS").as_str() {
        "ascii" | "off" | "none" => return IconSet::Ascii,
        "unicode" => return IconSet::Unicode,
        "nerd" => return IconSet::Nerd,
        _ => {}
    }
    let (term, program) = (get("TERM"), get("TERM_PROGRAM"));
    // Linux virtual consoles and dumb terminals have no glyphs.
    if term == "linux" || term == "dumb" {
        return IconSet::Ascii;
    }
    // Terminals with Nerd Font symbols built in.
    let bundled = ["kitty", "ghostty", "wezterm"]
        .iter()
        .any(|t| term.contains(t) || program.contains(t))
        || [
            "KITTY_WINDOW_ID",
            "GHOSTTY_RESOURCES_DIR",
            "WEZTERM_EXECUTABLE",
        ]
        .iter()
        .any(|k| var(k).is_some());
    // Over SSH the fonts here are not the ones drawing, and Windows
    // terminals do not fall back to other installed fonts.
    let fonts_count = !cfg!(windows) && var("SSH_CONNECTION").is_none();
    if bundled || (fonts_count && font()) {
        IconSet::Nerd
    } else {
        IconSet::Unicode
    }
}

/// Whether one of `dirs` (or a folder in it, two levels down) holds a Nerd Font.
pub(crate) fn nerd_font_installed(dirs: &[std::path::PathBuf]) -> bool {
    fn scan(dir: &Path, depth: usize) -> bool {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return false;
        };
        entries.flatten().any(|e| {
            let name = e.file_name().to_string_lossy().to_lowercase();
            name.contains("nerd")
                || (depth > 0
                    && e.file_type().is_ok_and(|t| t.is_dir())
                    && scan(&e.path(), depth - 1))
        })
    }
    dirs.iter().any(|d| scan(d, 2))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_picks_nerd_only_where_the_glyphs_show() {
        type Env = &'static [(&'static str, &'static str)];
        let cases: &[(Env, bool, IconSet)] = &[
            (&[("TERM", "xterm-256color")], false, IconSet::Unicode),
            (&[("TERM", "xterm-kitty")], false, IconSet::Nerd),
            (
                &[("TERM", "tmux-256color"), ("KITTY_WINDOW_ID", "1")],
                false,
                IconSet::Nerd,
            ),
            (&[("TERM_PROGRAM", "WezTerm")], false, IconSet::Nerd),
            (
                &[("TERM_PROGRAM", "Apple_Terminal")],
                false,
                IconSet::Unicode,
            ),
            (
                &[("TERM", "xterm-256color")],
                true,
                if cfg!(windows) {
                    IconSet::Unicode
                } else {
                    IconSet::Nerd
                },
            ),
            (
                &[("TERM", "xterm-256color"), ("SSH_CONNECTION", "x")],
                true,
                IconSet::Unicode,
            ),
            (&[("TERM", "linux")], true, IconSet::Ascii),
            (
                &[("TERM", "linux"), ("SKINK_ICONS", "nerd")],
                false,
                IconSet::Nerd,
            ),
            (
                &[("TERM", "xterm-kitty"), ("SKINK_ICONS", "unicode")],
                true,
                IconSet::Unicode,
            ),
        ];
        for (env, font, want) in cases {
            let var = |k: &str| {
                env.iter()
                    .find(|(n, _)| *n == k)
                    .map(|(_, v)| (*v).to_owned())
            };
            assert_eq!(detect(&var, &|| *font), *want, "{env:?} font={font}");
        }
    }

    #[test]
    fn nerd_and_ascii() {
        let p = Path::new("src/main.rs");
        assert_eq!(IconSet::Nerd.file(p), "\u{e7a8}");
        assert_eq!(IconSet::Ascii.file(p), "-");
        assert_eq!(IconSet::Ascii.pill_left(), "");
        assert_eq!(IconSet::Nerd.file(Path::new("x.unknown")), "\u{f15b}");
    }
}
