//! Text edits that forgive what agents get wrong: `insert` next to a
//! definition (no anchor text to copy), and `edit` whose old text is off by
//! indentation (used when it matches once) or not there (the closest lines
//! come back, numbered, to copy from).

use super::*;
use crate::InsertAt;

/// Leading whitespace of a line.
fn indent_of(line: &str) -> &str {
    &line[..line.len() - line.trim_start().len()]
}

/// `src` moved to `indent`: its common indentation replaced; no trailing
/// line break.
pub(super) fn reindent(src: &str, indent: &str) -> String {
    let src = src.trim_matches('\n');
    let common = src
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| indent_of(l).len())
        .min()
        .unwrap_or(0);
    src.lines()
        .map(|l| match l.trim().is_empty() {
            true => String::new(),
            false => format!("{indent}{}", l.get(common..).unwrap_or(l.trim_start())),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Where an old text matches when indentation and spaces at line ends
/// are ignored.
enum Loose {
    /// Once: these bytes, and what the new text becomes there.
    One((usize, usize), String),
    /// More than once: at these 1-based lines.
    Many(Vec<usize>),
    None,
}

fn loose(text: &str, old: &str, new: &str) -> Loose {
    let old_lines: Vec<&str> = old.trim_matches('\n').lines().collect();
    let file: Vec<&str> = text.lines().collect();
    let n = old_lines.len();
    if n == 0 || old.trim().is_empty() || n > file.len() {
        return Loose::None;
    }
    let fits = |i: usize| {
        (0..n).all(|k| {
            let (f, o) = (file[i + k].trim(), old_lines[k].trim());
            match (k, n) {
                (0, 1) => f.contains(o),
                (0, _) => f.ends_with(o),
                (k, n) if k == n - 1 => f.starts_with(o),
                _ => f == o,
            }
        })
    };
    let hits: Vec<usize> = (0..=file.len() - n).filter(|&i| fits(i)).collect();
    let i = match hits.as_slice() {
        [] => return Loose::None,
        [i] => *i,
        many => return Loose::Many(many.iter().map(|i| i + 1).collect()),
    };
    let (first, o0) = (file[i].trim_end(), old_lines[0].trim());
    let start = text::line_start(text, i)
        + match n {
            1 => first.find(o0).unwrap_or(0),
            _ => first.len() - o0.len(),
        };
    let last = file[i + n - 1];
    let end = match n {
        1 => start + o0.len(),
        _ => {
            text::line_start(text, i + n - 1)
                + indent_of(last).len()
                + old_lines[n - 1].trim().len()
        }
    };
    // New lines after the first keep their place relative to the old text.
    let base = |lines: &[&str]| {
        lines
            .iter()
            .filter(|l| !l.trim().is_empty())
            .map(|l| indent_of(l))
            .min_by_key(|s| s.len())
            .unwrap_or("")
            .to_owned()
    };
    let old_base = base(&old_lines);
    let file_base = base(&file[i..i + n]);
    let new_text = new
        .trim_matches('\n')
        .lines()
        .enumerate()
        .map(|(k, l)| match k {
            0 => l.trim_start().to_owned(),
            _ if l.trim().is_empty() => String::new(),
            _ => format!(
                "{file_base}{}",
                l.strip_prefix(old_base.as_str()).unwrap_or(l.trim_start())
            ),
        })
        .collect::<Vec<_>>()
        .join("\n");
    Loose::One((start, end), new_text)
}

/// The lines most like the old text's first line, numbered.
fn closest(text: &str, old: &str) -> Option<String> {
    let first = old.lines().map(str::trim).find(|l| !l.is_empty())?;
    let n = old.trim_matches('\n').lines().count().max(1);
    let (best, score) = text
        .lines()
        .enumerate()
        .map(|(i, l)| (i, similar::TextDiff::from_chars(l.trim(), first).ratio()))
        .max_by(|a, b| a.1.total_cmp(&b.1))?;
    (score >= 0.5).then(|| {
        text.lines()
            .enumerate()
            .skip(best)
            .take(n + 1)
            .map(|(i, l)| format!("{:>5}  {l}\n", i + 1))
            .collect()
    })
}

impl Workspace {
    pub(super) fn insert(
        &self,
        target: &str,
        new: &str,
        at: InsertAt,
        dry_run: bool,
    ) -> Result<Outcome, String> {
        let s = self.resolve(target)?;
        let sym = s
            .symbol
            .as_ref()
            .ok_or_else(|| format!("{target}: not inside a definition"))?;
        let t = &s.text;
        let indent = indent_of(text::line(t, sym.first_line)).to_owned();
        let (byte, piece) = match at {
            InsertAt::Before => (sym.span.0, format!("{}\n\n", reindent(new, &indent))),
            InsertAt::After => {
                let lead = match t[..sym.span.1].ends_with('\n') {
                    true => "\n",
                    false => "\n\n",
                };
                (sym.span.1, format!("{lead}{}\n", reindent(new, &indent)))
            }
            InsertAt::Into => {
                if sym.first_line == sym.last_line {
                    return Err(format!(
                        "`{}` is on one line: use replace to give it a body",
                        sym.name
                    ));
                }
                let symbols = language_for_path(&s.path)
                    .map(|l| skink_syntax::outline(l, t))
                    .unwrap_or_default();
                let unit = match indent.contains('\t') || t.contains("\n\t") {
                    true => "\t",
                    false => "    ",
                };
                let inner = symbols
                    .iter()
                    .find(|c| {
                        c.depth == sym.depth + 1
                            && sym.first_line < c.first_line
                            && c.last_line <= sym.last_line
                    })
                    .map_or_else(
                        || format!("{indent}{unit}"),
                        |c| indent_of(text::line(t, c.first_line)).to_owned(),
                    );
                let last = text::line(t, sym.last_line).trim();
                let closer =
                    last == "end" || !last.is_empty() && last.chars().all(|c| "}]);".contains(c));
                let body = reindent(new, &inner);
                match closer {
                    // Before the closing line, a blank line after the
                    // members above it.
                    true => {
                        let above = text::line(t, sym.last_line - 1).trim();
                        let gap = match above.is_empty() || sym.last_line - 1 == sym.first_line {
                            true => "",
                            false => "\n",
                        };
                        (text::line_start(t, sym.last_line), format!("{gap}{body}\n"))
                    }
                    // No closing line (Python): after its last line.
                    false => (
                        text::line_start(t, sym.last_line + 1),
                        format!("\n{body}\n"),
                    ),
                }
            }
        };
        let after = text::apply(t, vec![(byte, byte, piece)]);
        self.write(vec![(s.path.clone(), t.clone(), after)], dry_run)
    }

    pub(super) fn edit(
        &self,
        path: &str,
        old: &str,
        new: &str,
        all: bool,
        dry_run: bool,
    ) -> Result<Outcome, String> {
        let p = self.path(path);
        let before = self.text(&p)?;
        let shown = self.show_path(&p);
        let found = match old.is_empty() {
            true => 0,
            false => before.matches(old).count(),
        };
        match (found, all) {
            (0, _) => match loose(&before, old, new) {
                Loose::One((a, b), new) => {
                    let after = text::apply(&before, vec![(a, b, new)]);
                    let mut o = self.write(vec![(p, before, after)], dry_run)?;
                    o.text = format!(
                        "matched ignoring indentation and line-end spaces\n{}",
                        o.text
                    );
                    Ok(o)
                }
                Loose::Many(lines) => Err(format!(
                    "{shown}: the old text is not there exactly; ignoring indentation it is at lines {}: give more of the text around it",
                    lines
                        .iter()
                        .map(usize::to_string)
                        .collect::<Vec<_>>()
                        .join(", ")
                )),
                Loose::None => Err(match closest(&before, old) {
                    Some(lines) => format!(
                        "{shown}: the old text is not in the file. The closest lines (copy the old text from them):\n{lines}"
                    ),
                    None => format!(
                        "{shown}: the old text is not in the file (outline and show print what is there)"
                    ),
                }),
            },
            (1, _) | (_, true) => {
                let after = before.replace(old, new);
                self.write(vec![(p, before, after)], dry_run)
            }
            (n, false) => Err(format!(
                "{shown}: the old text is there {n} times: give more of the text around it, or --all"
            )),
        }
    }
}
