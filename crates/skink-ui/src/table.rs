//! CSV and TSV files as an aligned table (`:preview`).

use crate::preview::{LineKind, Rendered};
use skink_syntax::{Hl, Span};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Wider cells are cut.
const MAX_CELL: usize = 60;
const MAX_ROWS: usize = 10_000;
const MAX_COLUMNS: usize = 256;
const BETWEEN: &str = " \u{2502} ";

#[derive(Debug, PartialEq, Eq)]
struct Row {
    /// The source line it starts on.
    line: usize,
    cells: Vec<String>,
}

/// The first `max` rows, and how many more there are.
fn parse(text: &str, delimiter: char, max: usize) -> (Vec<Row>, usize) {
    let (mut rows, mut more) = (Vec::new(), 0);
    let mut chars = text.chars().peekable();
    let mut line = 0;
    while chars.peek().is_some() {
        let mut row = Row {
            line,
            cells: Vec::new(),
        };
        let mut cell = String::new();
        loop {
            match chars.next() {
                // Quoted: only at the start of a cell; `""` is a quote.
                Some('"') if cell.is_empty() => loop {
                    match chars.next() {
                        Some('"') if chars.peek() == Some(&'"') => {
                            chars.next();
                            cell.push('"');
                        }
                        None | Some('"') => break,
                        Some(c) => {
                            line += usize::from(c == '\n');
                            cell.push(c);
                        }
                    }
                },
                Some(c) if c == delimiter => row.cells.push(std::mem::take(&mut cell)),
                Some('\r') if chars.peek() == Some(&'\n') => {}
                Some('\n') => {
                    line += 1;
                    break;
                }
                None => break,
                Some(c) => cell.push(c),
            }
        }
        row.cells.push(cell);
        if row.cells == [""] {
            continue; // a blank line
        }
        match rows.len() < max {
            true => rows.push(row),
            false => more += 1,
        }
    }
    (rows, more)
}

/// What separates the cells: what splits the first rows into the most
/// columns, the same number in each.
fn delimiter(text: &str) -> char {
    let score = |d: char| {
        let (rows, _) = parse(text, d, 10);
        let n = rows.first().map_or(0, |r| r.cells.len());
        let same = rows.iter().all(|r| r.cells.len() == n);
        (n > 1 && same, n)
    };
    // The last of equals wins.
    ['|', '\t', ';', ',']
        .into_iter()
        .max_by_key(|d| score(*d))
        .unwrap_or(',')
}

fn is_number(s: &str) -> bool {
    let s = s.trim();
    let s = s.strip_suffix('%').unwrap_or(s);
    s.parse::<f64>().is_ok_and(f64::is_finite)
}

/// One line of text, at most [`MAX_CELL`] wide.
fn shown(cell: &str) -> String {
    let flat: String = cell
        .trim()
        .chars()
        .map(|c| match c {
            '\n' => '\u{23ce}',
            '\t' | '\r' => ' ',
            c => c,
        })
        .collect();
    if flat.width() <= MAX_CELL {
        return flat;
    }
    let mut w = 0;
    let fits = |c: &char| {
        w += c.width().unwrap_or(0);
        w < MAX_CELL
    };
    let cut: String = flat.chars().take_while(fits).collect();
    cut + "\u{2026}"
}

pub fn render(text: &str, tabs: bool) -> Rendered {
    let text = text.trim_start_matches('\u{feff}');
    let delimiter = if tabs { '\t' } else { delimiter(text) };
    let (rows, more) = parse(text, delimiter, MAX_ROWS);
    let cells: Vec<Vec<String>> = rows
        .iter()
        .map(|r| r.cells.iter().take(MAX_COLUMNS).map(|c| shown(c)).collect())
        .collect();
    let columns = cells.iter().map(Vec::len).max().unwrap_or(0);
    let widths: Vec<usize> = (0..columns)
        .map(|c| {
            let w = cells.iter().filter_map(|r| r.get(c)).map(|s| s.width());
            w.max().unwrap_or(0).max(1)
        })
        .collect();
    let numeric: Vec<bool> = (0..columns)
        .map(|c| {
            let mut data = cells.iter().skip(1).filter_map(|r| r.get(c));
            let filled = data.by_ref().filter(|s| !s.is_empty());
            let mut filled = filled.peekable();
            filled.peek().is_some() && filled.all(|s| is_number(s))
        })
        .collect();
    let mut out = Rendered::default();
    let mut lines = Vec::new();
    for (r, row) in cells.iter().enumerate() {
        let mut line = String::new();
        let mut spans = Vec::new();
        let mut at = 0;
        for (c, &w) in widths.iter().enumerate() {
            let mut push = |s: &str, hl: Option<Hl>| {
                let n = s.chars().count();
                spans.extend(hl.map(|hl| Span {
                    start: at,
                    end: at + n,
                    hl,
                }));
                at += n;
                line.push_str(s);
            };
            if c > 0 {
                push(BETWEEN, Some(Hl::Comment));
            }
            let cell = row.get(c).map_or("", String::as_str);
            let pad = " ".repeat(w - cell.width());
            let hl = match (r, numeric[c]) {
                (0, _) => Some(Hl::Strong),
                (_, true) => Some(Hl::Number),
                (_, false) => None,
            };
            match numeric[c] {
                true => {
                    push(&pad, None);
                    push(cell, hl);
                }
                false => {
                    push(cell, hl);
                    push(&pad, None);
                }
            }
        }
        out.line_map.push((rows[r].line, lines.len()));
        lines.push(line);
        out.spans.push(spans);
        if r == 0 {
            let rule: Vec<String> = widths.iter().map(|w| "\u{2500}".repeat(*w)).collect();
            let rule = rule.join("\u{2500}\u{253c}\u{2500}");
            out.spans.push(vec![Span {
                start: 0,
                end: rule.chars().count(),
                hl: Hl::Comment,
            }]);
            lines.push(rule);
        }
    }
    let note = match (cells.is_empty(), more) {
        (true, _) => Some("The file is empty".to_owned()),
        (false, 0) => None,
        (false, n) => Some(format!("{n} more rows")),
    };
    if let Some(n) = note {
        out.spans.push(vec![Span {
            start: 0,
            end: n.chars().count(),
            hl: Hl::Comment,
        }]);
        lines.push(n);
    }
    out.kinds = vec![LineKind::Text; lines.len()];
    out.text = lines.join("\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cells_are_read_and_separators_found() {
        for (text, want) in [
            ("a,b\n1,2\n", vec![vec!["a", "b"], vec!["1", "2"]]),
            ("a;b\n1,5;2,5\n", vec![vec!["a", "b"], vec!["1,5", "2,5"]]),
            ("a\tb\r\n1\t2", vec![vec!["a", "b"], vec!["1", "2"]]),
            ("a|b\n", vec![vec!["a", "b"]]),
            (
                "n,q\n\"x, y\",\"say \"\"hi\"\"\"\n",
                vec![vec!["n", "q"], vec!["x, y", "say \"hi\""]],
            ),
            (
                "a,b\n\"1\n2\",3\n\n4,\n",
                vec![vec!["a", "b"], vec!["1\n2", "3"], vec!["4", ""]],
            ),
            ("one\ntwo\n", vec![vec!["one"], vec!["two"]]),
            ("a,\"open", vec![vec!["a", "open"]]),
            ("", vec![]),
        ] {
            let (rows, more) = parse(text, delimiter(text), 99);
            let got: Vec<_> = rows.into_iter().map(|r| r.cells).collect();
            assert_eq!(
                (got, more),
                (
                    want.iter()
                        .map(|r| r.iter().map(|s| (*s).to_owned()).collect())
                        .collect::<Vec<Vec<_>>>(),
                    0
                ),
                "{text:?}"
            );
        }
        let (rows, more) = parse("a\n\"b\nc\"\nd\ne\n", ',', 3);
        let lines: Vec<_> = rows.iter().map(|r| r.line).collect();
        assert_eq!((lines, more), (vec![0, 1, 3], 1));
    }

    #[test]
    fn columns_line_up_and_numbers_go_right() {
        let long = "x".repeat(80);
        let text = format!("\u{feff}name,count\n\u{6f22}\u{5b57},7\nb,12.5\nshort\n{long},\n");
        let r = render(&text, false);
        let lines: Vec<&str> = r.text.split('\n').collect();
        assert!(lines[0].starts_with("name "));
        assert!(lines[0].ends_with("\u{2502} count"));
        assert!(lines[2].ends_with("\u{2502}     7"), "{}", lines[2]);
        assert!(lines[3].ends_with("\u{2502}  12.5"), "{}", lines[3]);
        assert!(lines[5].contains("x\u{2026} \u{2502}"), "{}", lines[5]);
        let widths: Vec<usize> = lines.iter().map(|l| l.width()).collect();
        assert!(widths.iter().all(|w| *w == widths[0]), "{widths:?}");
        assert_eq!(r.preview_line(2), 3);
        assert_eq!(render("", true).text, "The file is empty");
        let many = "a\n".repeat(MAX_ROWS + 5);
        assert!(render(&many, false).text.ends_with("\n5 more rows"));
    }
}
