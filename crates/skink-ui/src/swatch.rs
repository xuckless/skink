//! Colours written in the text (`#7aa2f7`, `rgb(...)`, `hsl(...)`), shown
//! as a small square before them: from the language server where it knows
//! (`textDocument/documentColor`), else read from the line.

use crate::App;
use crate::intel::is_word;
use crate::theme::Rgb;

/// How `#` is used in a kind of file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Hash {
    /// Colours, and id selectors (`#fade {`).
    Css,
    /// Colours inside values; also comments, anchors and numbers.
    Values,
}

const FILES: &[(&str, Hash)] = &[
    ("css", Hash::Css),
    ("scss", Hash::Css),
    ("sass", Hash::Css),
    ("less", Hash::Css),
    ("html", Hash::Values),
    ("htm", Hash::Values),
    ("svg", Hash::Values),
    ("xml", Hash::Values),
    ("vue", Hash::Values),
    ("svelte", Hash::Values),
    ("json", Hash::Values),
    ("jsonc", Hash::Values),
    ("json5", Hash::Values),
    ("toml", Hash::Values),
    ("yaml", Hash::Values),
    ("yml", Hash::Values),
    ("ini", Hash::Values),
    ("conf", Hash::Values),
    ("cfg", Hash::Values),
    ("config", Hash::Values),
    ("theme", Hash::Values),
    ("properties", Hash::Values),
    ("tmtheme", Hash::Values),
];

/// Longer lines (minified files) are left alone.
const MAX_LINE: usize = 2000;
const MAX_PER_LINE: usize = 32;

impl App {
    /// The colours on `line`: (char column, colour).
    pub(crate) fn swatches(&self, line: usize) -> Vec<(usize, Rgb)> {
        if !self.doc_settings().color_swatches {
            return Vec::new();
        }
        let known = self.doc.colors.on_line(line);
        if !known.is_empty() {
            let known = known.iter().take(MAX_PER_LINE);
            return known.map(|m| (m.start, m.what)).collect();
        }
        let Some(path) = self.doc.editor.buffer.path() else {
            return Vec::new();
        };
        // `config` (Ghostty) has no extension, only a name.
        let ext = path.extension().or(path.file_name()).unwrap_or_default();
        let ext = ext.to_string_lossy().to_lowercase();
        let Some((_, hash)) = FILES.iter().find(|f| f.0 == ext) else {
            return Vec::new();
        };
        let buf = &self.doc.editor.buffer;
        if line >= buf.len_lines() || buf.line_len(line) > MAX_LINE {
            return Vec::new();
        }
        colors_in(&buf.line_text(line), *hash)
    }
}

fn colors_in(text: &str, hash: Hash) -> Vec<(usize, Rgb)> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() && out.len() < MAX_PER_LINE {
        let boundary = i == 0 || !(is_word(chars[i - 1]) || chars[i - 1] == '-');
        let found = match chars[i] {
            '#' if boundary => hex(&chars, i, hash),
            'r' | 'R' | 'h' | 'H' if boundary => function(&chars, i),
            _ => None,
        };
        match found {
            Some((len, rgb)) => {
                out.push((i, rgb));
                i += len;
            }
            None => i += 1,
        }
    }
    out
}

fn hex(chars: &[char], at: usize, hash: Hash) -> Option<(usize, Rgb)> {
    let digits: Vec<u8> = chars[at + 1..]
        .iter()
        .map_while(|c| c.to_digit(16).map(|d| d as u8))
        .take(9)
        .collect();
    let end = at + 1 + digits.len();
    if chars.get(end).is_some_and(|c| is_word(*c) || *c == '-') {
        return None;
    }
    let rgb = match digits[..] {
        [r, g, b] | [r, g, b, _] => (r * 17, g * 17, b * 17),
        [a, b, c, d, e, f] | [a, b, c, d, e, f, _, _] => (a * 16 + b, c * 16 + d, e * 16 + f),
        _ => return None,
    };
    let before = chars[..at].iter().rev().find(|c| !c.is_whitespace());
    let spaced = at > 0 && chars[at - 1].is_whitespace();
    let after_mark = before.is_some_and(|c| "\"'`:=(,[>".contains(*c));
    let colour = match hash {
        // A selector opens a block, or goes on in the next line.
        Hash::Css => {
            let rest = chars[end..].iter().find(|c| matches!(c, '{' | ';' | '}'));
            let listed = before.is_none() && chars.last() == Some(&',');
            rest != Some(&'{') && !listed
        }
        // `fix #123` is a number, `color #7aa2f7` a colour.
        Hash::Values if digits.len() < 6 => after_mark,
        Hash::Values => after_mark || (spaced && before.is_some()),
    };
    colour.then_some((end - at, rgb))
}

/// `rgb(1, 2, 3)`, `rgba(1 2 3 / 50%)`, `hsl(217deg 92% 76%)`.
fn function(chars: &[char], at: usize) -> Option<(usize, Rgb)> {
    let rest: String = chars[at..].iter().take(64).collect();
    let (name, args) = rest.split_once('(')?;
    let (args, _) = args.split_once(')')?;
    let len = name.chars().count() + args.chars().count() + 2;
    let args: Vec<&str> = args
        .split([',', ' ', '/', '\t'])
        .filter(|a| !a.is_empty())
        .collect();
    if !(3..=4).contains(&args.len()) {
        return None;
    }
    let number = |s: &str| s.parse::<f64>().ok().filter(|n| n.is_finite());
    let percent = |s: &str| number(s.strip_suffix('%')?);
    let byte = |f: f64| f.round().clamp(0.0, 255.0) as u8;
    let rgb = match name.to_lowercase().as_str() {
        "rgb" | "rgba" => {
            let part = |s: &str| match percent(s) {
                Some(p) => Some(byte(p / 100.0 * 255.0)),
                None => number(s).map(byte),
            };
            (part(args[0])?, part(args[1])?, part(args[2])?)
        }
        "hsl" | "hsla" => {
            let h = number(args[0].strip_suffix("deg").unwrap_or(args[0]))?;
            let of_hundred = |s: &str| {
                let n = percent(s).or_else(|| number(s))?;
                Some((n / 100.0).clamp(0.0, 1.0))
            };
            let (s, l) = (of_hundred(args[1])?, of_hundred(args[2])?);
            let part = |n: f64| {
                let k = (n + h.rem_euclid(360.0) / 30.0) % 12.0;
                let a = s * l.min(1.0 - l);
                byte(255.0 * (l - a * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0)))
            };
            (part(0.0), part(8.0), part(4.0))
        }
        _ => return None,
    };
    Some((len, rgb))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_are_found_and_lookalikes_are_not() {
        use Hash::{Css, Values};
        let blue = (0x7a, 0xa2, 0xf7);
        for (text, hash, want) in [
            ("color: #7aa2f7;", Css, vec![(7, blue)]),
            ("color: #7AA2F780;", Css, vec![(7, blue)]),
            ("color:#fff", Css, vec![(6, (255, 255, 255))]),
            (
                "a { color: #f00; background: #00ff00 }",
                Css,
                vec![(11, (255, 0, 0)), (29, (0, 255, 0))],
            ),
            ("  #f00 0%,", Css, vec![]),
            ("#fade { x: 1 }", Css, vec![]),
            ("a:hover #add, #bad {", Css, vec![]),
            ("--c: rgb(1, 2, 3);", Css, vec![(5, (1, 2, 3))]),
            ("rgba(100% 0% 50% / 0.5)", Css, vec![(0, (255, 0, 128))]),
            ("hsl(0, 100%, 50%)", Css, vec![(0, (255, 0, 0))]),
            ("HSL(240deg 100% 25%)", Css, vec![(0, (0, 0, 128))]),
            ("hsl(-120 100% 50%)", Css, vec![(0, (0, 0, 255))]),
            ("rgb(var(--x))", Css, vec![]),
            ("rgb(1, 2)", Css, vec![]),
            ("argb(1, 2, 3)", Css, vec![]),
            ("rgb(nan, inf, 1)", Css, vec![]),
            ("\"fg\": \"#7aa2f7\",", Values, vec![(7, blue)]),
            ("foreground #7aa2f7", Values, vec![(11, blue)]),
            ("bg = '#abc'", Values, vec![(6, (0xaa, 0xbb, 0xcc))]),
            ("# fixes #123 and #4567", Values, vec![]),
            ("#123456", Values, vec![]),
            ("&#123; a#abcdef", Values, vec![]),
            ("x: #12345", Values, vec![]),
            ("x: #abcdefg", Values, vec![]),
            ("", Values, vec![]),
            ("é: '#fff'", Values, vec![(4, (255, 255, 255))]),
        ] {
            assert_eq!(colors_in(text, hash), want, "{text}");
        }
    }
}
