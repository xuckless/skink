//! Lines, columns and diffs over plain strings.

use skink_lsp::{Range, TextEdit};

/// Byte offset of 0-based `line`, char column `col` (clamped to the line).
pub fn offset(text: &str, line: usize, col: usize) -> usize {
    let start = line_start(text, line);
    let rest = &text[start..];
    let end = rest.find('\n').unwrap_or(rest.len());
    let line_text = rest[..end].strip_suffix('\r').unwrap_or(&rest[..end]);
    start
        + line_text
            .char_indices()
            .nth(col)
            .map_or(line_text.len(), |(i, _)| i)
}

/// Byte where 0-based `line` starts (the end of the text past the last).
pub fn line_start(text: &str, line: usize) -> usize {
    if line == 0 {
        return 0;
    }
    text.match_indices('\n')
        .nth(line - 1)
        .map_or(text.len(), |(i, _)| i + 1)
}

/// 0-based `line` without its line ending.
pub fn line(text: &str, line: usize) -> &str {
    let start = line_start(text, line);
    let rest = &text[start..];
    let end = rest.find('\n').unwrap_or(rest.len());
    rest[..end].strip_suffix('\r').unwrap_or(&rest[..end])
}

pub fn range_bytes(text: &str, r: &Range) -> (usize, usize) {
    let a = offset(text, r.start.line, r.start.col);
    let b = offset(text, r.end.line, r.end.col);
    (a.min(b), a.max(b))
}

/// `text` with the edits (byte ranges) applied; overlapping ones after the
/// first are dropped.
pub fn apply(text: &str, mut edits: Vec<(usize, usize, String)>) -> String {
    edits.sort_by_key(|e| (e.0, e.1));
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for (a, b, new) in edits {
        if a < at {
            continue;
        }
        out.push_str(&text[at..a]);
        out.push_str(&new);
        at = b;
    }
    out.push_str(&text[at..]);
    out
}

pub fn apply_lsp(text: &str, edits: &[TextEdit]) -> String {
    let bytes = edits
        .iter()
        .map(|e| {
            let (a, b) = range_bytes(text, &e.range);
            (a, b, e.new_text.clone())
        })
        .collect();
    apply(text, bytes)
}

/// A unified diff of one file.
pub fn unified(name: &str, old: &str, new: &str) -> String {
    similar::TextDiff::from_lines(old, new)
        .unified_diff()
        .context_radius(2)
        .header(&format!("a/{name}"), &format!("b/{name}"))
        .to_string()
}

/// Char column of the first whole-word `word` on `line_text`.
pub fn word_col(line_text: &str, word: &str) -> Option<usize> {
    let is_word = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    let mut from = 0;
    while let Some(i) = line_text[from..].find(word).map(|i| i + from) {
        let before = line_text[..i].chars().next_back();
        let after = line_text[i + word.len()..].chars().next();
        if !before.is_some_and(is_word) && !after.is_some_and(is_word) {
            return Some(line_text[..i].chars().count());
        }
        from = i + word.len().max(1);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_are_chars_and_words_are_whole() {
        let t = "fn é() {}\r\nlet ab = a;\n";
        assert_eq!(offset(t, 0, 4), "fn é".len());
        assert_eq!(line(t, 0), "fn é() {}");
        assert_eq!(offset(t, 1, 99), t.len() - 1);
        assert_eq!(word_col("let ab = a;", "a"), Some(9));
        assert_eq!(
            apply("abcdef", vec![(4, 5, "E".into()), (0, 1, "A".into())]),
            "AbcdEf"
        );
    }
}
