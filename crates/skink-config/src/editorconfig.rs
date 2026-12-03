//! `.editorconfig` (editorconfig.org): the rules for one file, from its
//! folder up to the first file that says `root = true`.

use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndentStyle {
    Tab,
    Space,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Eol {
    Lf,
    CrLf,
}

/// What the rules say; `None`: nothing (or `unset`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Rules {
    pub indent_style: Option<IndentStyle>,
    /// Columns per indent level (and per tab).
    pub width: Option<usize>,
    pub eol: Option<Eol>,
    pub trim: Option<bool>,
    pub final_newline: Option<bool>,
}

/// Larger files are not read: nobody writes them by hand.
const MAX_BYTES: u64 = 256 << 10;

/// The rules for `path` (absolute). Git's own files have none: trimming a
/// hunk being edited would break the patch.
pub fn rules_for(path: &Path) -> Rules {
    if path.components().any(|c| c.as_os_str() == ".git") {
        return Rules::default();
    }
    let mut files = Vec::new();
    for dir in path.ancestors().skip(1) {
        let file = dir.join(".editorconfig");
        let small = std::fs::metadata(&file).is_ok_and(|m| m.is_file() && m.len() <= MAX_BYTES);
        let Some(text) = small.then(|| std::fs::read_to_string(&file).ok()).flatten() else {
            continue;
        };
        let root = is_root(&text);
        files.push((dir, text));
        if root {
            break;
        }
    }
    let mut props = Props::default();
    // Outermost first: nearer files win.
    for (dir, text) in files.iter().rev() {
        if let Ok(rel) = path.strip_prefix(dir) {
            let rel = rel.to_string_lossy().replace('\\', "/");
            props.read(text, &rel);
        }
    }
    props.rules()
}

/// `key = value` (both lower case) of a line that has one.
fn pair(line: &str) -> Option<(String, String)> {
    let line = line.trim();
    if line.starts_with(['#', ';', '[']) {
        return None;
    }
    let (k, v) = line.split_once('=')?;
    Some((k.trim().to_lowercase(), v.trim().to_lowercase()))
}

fn is_root(text: &str) -> bool {
    text.lines()
        .take_while(|l| !l.trim_start().starts_with('['))
        .any(|l| pair(l) == Some(("root".into(), "true".into())))
}

/// Values as written, so a later `unset` can take one back.
#[derive(Default)]
struct Props(std::collections::HashMap<String, String>);

impl Props {
    fn read(&mut self, text: &str, rel: &str) {
        let mut applies = false;
        for line in text.trim_start_matches('\u{feff}').lines() {
            let t = line.trim();
            if let Some(p) = t.strip_prefix('[').and_then(|t| t.strip_suffix(']')) {
                applies = matches(p, rel);
            } else if let Some((k, v)) = pair(t).filter(|_| applies) {
                self.0.insert(k, v);
            }
        }
    }

    fn rules(&self) -> Rules {
        let get = |k: &str| self.0.get(k).map(String::as_str);
        let columns = |k: &str| {
            get(k)
                .and_then(|v| v.parse().ok())
                .filter(|n| (1..=16).contains(n))
        };
        let flag = |k: &str| match get(k) {
            Some("true") => Some(true),
            Some("false") => Some(false),
            _ => None,
        };
        let indent_style = match get("indent_style") {
            Some("tab") => Some(IndentStyle::Tab),
            Some("space") => Some(IndentStyle::Space),
            _ => None,
        };
        let (size, tab) = (columns("indent_size"), columns("tab_width"));
        Rules {
            indent_style,
            // Skink has one width: the tab's where tabs indent.
            width: match indent_style {
                Some(IndentStyle::Tab) => tab.or(size),
                _ => size.or(tab),
            },
            eol: match get("end_of_line") {
                Some("lf") => Some(Eol::Lf),
                Some("crlf") => Some(Eol::CrLf),
                _ => None,
            },
            trim: flag("trim_trailing_whitespace"),
            final_newline: flag("insert_final_newline"),
        }
    }
}

/// Whether the section `pattern` names `rel` (its path under the file's
/// folder, with `/`).
fn matches(pattern: &str, rel: &str) -> bool {
    // With a slash it is a path from the folder; else a name at any depth.
    let name = rel.rsplit('/').next().unwrap_or(rel);
    let (pattern, subject) = match pattern.contains('/') {
        true => (pattern.strip_prefix('/').unwrap_or(pattern), rel),
        false => (pattern, name),
    };
    let p: Vec<char> = pattern.chars().collect();
    let s: Vec<char> = subject.chars().collect();
    glob(&p, &s, &mut STEPS.clone())
}

/// A pattern that needs more work than this matches nothing.
const STEPS: u32 = 50_000;

fn glob(p: &[char], s: &[char], steps: &mut u32) -> bool {
    let Some(left) = steps.checked_sub(1) else {
        return false;
    };
    *steps = left;
    let Some(&c) = p.first() else {
        return s.is_empty();
    };
    match c {
        '*' if p.get(1) == Some(&'*') => {
            // `**/` is also no folder at all.
            (p.get(2) == Some(&'/') && glob(&p[3..], s, steps))
                || (0..=s.len()).any(|i| glob(&p[2..], &s[i..], steps))
        }
        '*' => {
            let end = s.iter().position(|c| *c == '/').unwrap_or(s.len());
            (0..=end).any(|i| glob(&p[1..], &s[i..], steps))
        }
        '?' => s.first().is_some_and(|c| *c != '/') && glob(&p[1..], &s[1..], steps),
        '[' => match set(p, s.first().copied()) {
            Some((hit, used)) => hit && glob(&p[used..], &s[1..], steps),
            None => s.first() == Some(&'[') && glob(&p[1..], &s[1..], steps),
        },
        '{' => match alternatives(p) {
            Some((alts, used)) => alts.iter().any(|a| {
                let whole: Vec<char> = a.iter().chain(&p[used..]).copied().collect();
                glob(&whole, s, steps)
            }),
            None => s.first() == Some(&'{') && glob(&p[1..], &s[1..], steps),
        },
        '\\' if p.len() > 1 => s.first() == p.get(1) && glob(&p[2..], &s[1..], steps),
        c => s.first() == Some(&c) && glob(&p[1..], &s[1..], steps),
    }
}

/// `[abc]`, `[!abc]`, `[a-z]` against one char: (fits, pattern chars used).
fn set(p: &[char], c: Option<char>) -> Option<(bool, usize)> {
    let close = p.iter().skip(2).position(|c| *c == ']')? + 2;
    let (not, body) = match p[1] {
        '!' => (true, &p[2..close]),
        _ => (false, &p[1..close]),
    };
    let Some(c) = c.filter(|c| *c != '/') else {
        return Some((false, close + 1));
    };
    let range = body
        .windows(3)
        .any(|w| w[1] == '-' && (w[0]..=w[2]).contains(&c));
    Some(((range || body.contains(&c)) != not, close + 1))
}

/// The choices of `{a,b}` or `{1..9}` and the pattern chars it takes;
/// `None` for braces that are neither (`{single}`).
fn alternatives(p: &[char]) -> Option<(Vec<Vec<char>>, usize)> {
    let mut depth = 0;
    let mut alts = vec![Vec::new()];
    for (i, &c) in p.iter().enumerate() {
        match c {
            '{' => depth += 1,
            '}' => depth -= 1,
            _ => {}
        }
        match (c, depth) {
            ('{', 1) => {}
            ('}', 0) if alts.len() > 1 => return Some((alts, i + 1)),
            ('}', 0) => {
                let body: String = alts.remove(0).into_iter().collect();
                let (a, b) = body.split_once("..")?;
                let (a, b): (i32, i32) = (a.parse().ok()?, b.parse().ok()?);
                let (a, b) = (a.min(b), a.max(b));
                if i64::from(b) - i64::from(a) > 1000 {
                    return None;
                }
                let all = (a..=b).map(|n| n.to_string().chars().collect());
                return Some((all.collect(), i + 1));
            }
            (',', 1) => alts.push(Vec::new()),
            (c, _) => alts.last_mut()?.push(c),
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn section_names() {
        for (pattern, path, want) in [
            ("*", "a.rs", true),
            ("*", "x/y/a.rs", true),
            ("*.rs", "x/a.rs", true),
            ("*.rs", "a.rsx", false),
            ("/*.rs", "x/a.rs", false),
            ("src/*.rs", "src/a.rs", true),
            ("src/*.rs", "src/x/a.rs", false),
            ("src/**.rs", "src/x/a.rs", true),
            ("src/**/a.rs", "src/a.rs", true),
            ("**/x/*", "a/b/x/c", true),
            ("*.{rs,toml}", "Cargo.toml", true),
            ("*.{rs,toml}", "a.md", false),
            ("{a,b{c,d}}.x", "bd.x", true),
            ("{Makefile}", "{Makefile}", true),
            ("f{1..3}", "f2", true),
            ("f{1..3}", "f4", false),
            ("f{2..-1}", "f0", true),
            ("[ab].c", "b.c", true),
            ("[!ab].c", "b.c", false),
            ("[a-c].c", "b.c", true),
            ("?.c", "x.c", true),
            ("?.c", "xy.c", false),
            ("a\\*b", "a*b", true),
            ("a\\*b", "axb", false),
            ("[", "[", true),
            ("{", "{", true),
            ("[a", "", false),
        ] {
            assert_eq!(matches(pattern, path), want, "{pattern} {path}");
        }
        // Gives up instead of running for ages.
        assert!(!matches(
            &"*a".repeat(40),
            &"a".repeat(200)[..199].replace('a', "b")
        ));
        assert!(!matches(
            &"**a".repeat(30),
            &"a".repeat(120).replace("aa", "ab")
        ));
    }

    #[test]
    fn nearer_files_win_until_root() {
        let dir = std::env::temp_dir().join(format!("skink-ec-{}", std::process::id()));
        let sub = dir.join("sub");
        std::fs::create_dir_all(sub.join(".git")).unwrap();
        std::fs::write(
            dir.join(".editorconfig"),
            "root = true\n[*]\nindent_style = space\nindent_size = 2\nend_of_line = lf\n\
             insert_final_newline = true\ntrim_trailing_whitespace = true\n\
             [*.md]\ntrim_trailing_whitespace = false\n[Makefile]\nindent_style = TAB\nindent_size = tab\ntab_width = 8\n",
        )
        .unwrap();
        std::fs::write(
            sub.join(".editorconfig"),
            "; nearer\n[*.py]\nindent_size = 4\nend_of_line = unset\n[*.zz]\nindent_size = 99\n",
        )
        .unwrap();
        let base = Rules {
            indent_style: Some(IndentStyle::Space),
            width: Some(2),
            eol: Some(Eol::Lf),
            trim: Some(true),
            final_newline: Some(true),
        };
        let cases = [
            ("a.rs", base),
            (
                "a.md",
                Rules {
                    trim: Some(false),
                    ..base
                },
            ),
            (
                "sub/Makefile",
                Rules {
                    indent_style: Some(IndentStyle::Tab),
                    width: Some(8),
                    ..base
                },
            ),
            (
                "sub/a.py",
                Rules {
                    width: Some(4),
                    eol: None,
                    ..base
                },
            ),
            // Nonsense is no rule.
            (
                "sub/a.zz",
                Rules {
                    width: None,
                    ..base
                },
            ),
            ("sub/.git/COMMIT_EDITMSG", Rules::default()),
        ];
        for (name, want) in cases {
            assert_eq!(rules_for(&dir.join(name)), want, "{name}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
