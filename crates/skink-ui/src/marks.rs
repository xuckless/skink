//! What is known about the names on screen: every use of the symbol at the
//! cursor, and what the server says each name is. Both are asked for
//! quietly, after typing stops.

use crate::doc::DocId;
use crate::intel::{Want, char_range, is_word};
use crate::lsp::Ask;
use crate::view::StyleSpan;
use crate::{App, doc};
use skink_core::Buffer;
use skink_lsp::{Access, ColorAt, Highlight, SemanticToken, TokenKind, TokenModifier};
use skink_syntax::{Hl, Lang};
use std::time::{Duration, Instant};

/// The word at the cursor (chars), in one version of one document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct At {
    doc: DocId,
    rev: u64,
    start: usize,
    end: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Occurrences {
    /// The cursor is on no word.
    Off,
    /// Waiting for the cursor to stay.
    Settling {
        at: At,
        since: Instant,
    },
    Asked(At),
    ByServer {
        at: At,
        spans: Vec<(usize, usize, Access)>,
    },
    /// No server to ask: the same word elsewhere on screen.
    ByWord(At),
}

impl Occurrences {
    fn at(&self) -> Option<At> {
        match self {
            Occurrences::Off => None,
            Occurrences::Settling { at, .. }
            | Occurrences::Asked(at)
            | Occurrences::ByServer { at, .. }
            | Occurrences::ByWord(at) => Some(*at),
        }
    }
}

const SETTLE: Duration = Duration::from_millis(150);

/// The text an answer is about, and how often the server had called its
/// answers stale by then.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stamp {
    rev: u64,
    refreshes: u64,
}

/// `what` about chars `start..end` of a line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mark<T> {
    pub line: usize,
    pub start: usize,
    pub end: usize,
    pub what: T,
}

/// A server's answer about a whole document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Held<T> {
    None,
    /// For `stamp`; `marks` (in order) were moved along to revision `rev`.
    Known {
        stamp: Stamp,
        rev: u64,
        marks: Vec<Mark<T>>,
    },
    /// Not from this server, or not for this text.
    Unavailable(Stamp),
}

impl<T> Held<T> {
    fn fits(&self, now: Stamp) -> bool {
        match self {
            Held::None => false,
            Held::Known { stamp, .. } | Held::Unavailable(stamp) => *stamp == now,
        }
    }

    pub fn set(&mut self, stamp: Stamp, mut marks: Vec<Mark<T>>) {
        marks.sort_by_key(|m| (m.line, m.start));
        *self = Held::Known {
            stamp,
            rev: stamp.rev,
            marks,
        };
    }

    pub fn on_line(&self, line: usize) -> &[Mark<T>] {
        let Held::Known { marks, .. } = self else {
            return &[];
        };
        let a = marks.partition_point(|m| m.line < line);
        let b = marks.partition_point(|m| m.line <= line);
        &marks[a..b]
    }

    /// Move the marks with the edits made since, until the next answer.
    pub fn follow(&mut self, buf: &Buffer) {
        let Held::Known { rev, marks, .. } = self else {
            return;
        };
        if *rev == buf.revision() {
            return;
        }
        let Some(edits) = buf.edits_since(*rev) else {
            *self = Held::None;
            return;
        };
        *rev = buf.revision();
        for e in edits {
            marks.retain_mut(|m| {
                if m.line < e.start.row {
                    return true;
                }
                if m.line > e.old_end.row {
                    m.line = m.line - e.old_end.row + e.new_end.row;
                    return true;
                }
                // On an edited line: kept when wholly before or after. Columns
                // are bytes here; a line with wider text is off until the
                // next answer.
                if m.line == e.start.row && m.end <= e.start.col {
                    return true;
                }
                if m.line == e.old_end.row && m.start >= e.old_end.col {
                    m.line = e.new_end.row;
                    m.start = m.start - e.old_end.col + e.new_end.col;
                    m.end = m.end - e.old_end.col + e.new_end.col;
                    return true;
                }
                false
            });
        }
    }
}

/// What a token is, for its style.
pub type Token = (TokenKind, Vec<TokenModifier>);

impl App {
    /// The word at the cursor, when its uses should be marked.
    fn marked_word(&self) -> Option<At> {
        let ed = &self.doc.editor;
        let code = self.doc.syntax.as_ref().is_some_and(|s| {
            // Prose repeats its words all the time.
            s.hl.lang() != Lang::Markdown
        });
        if !code
            || !self.doc_settings().occurrences
            || ed.selection().is_some()
            || ed.cursor_count() > 1
        {
            return None;
        }
        let text = ed.buffer.line_text(ed.cursor.line);
        let chars: Vec<char> = text.chars().collect();
        let col = ed.cursor.col.min(chars.len());
        let start = col
            - chars[..col]
                .iter()
                .rev()
                .take_while(|c| is_word(**c))
                .count();
        let end = col + chars[col..].iter().take_while(|c| is_word(**c)).count();
        if chars.get(start).is_none_or(|c| c.is_ascii_digit()) || start == end {
            return None;
        }
        let base = ed.buffer.line_to_char(ed.cursor.line);
        Some(At {
            doc: self.doc.id,
            rev: ed.buffer.revision(),
            start: base + start,
            end: base + end,
        })
    }

    fn stamp(&self) -> Stamp {
        Stamp {
            rev: self.doc.editor.buffer.revision(),
            refreshes: self.lsp.as_ref().map_or(0, |l| l.activity.refreshes),
        }
    }

    /// Ask what is not known yet about the live document (event loop).
    pub(crate) fn update_marks(&mut self) {
        match self.marked_word() {
            None => self.occurrences = Occurrences::Off,
            Some(at) if self.occurrences.at() == Some(at) => {}
            Some(at) => {
                self.occurrences = Occurrences::Settling {
                    at,
                    since: Instant::now(),
                }
            }
        }
        // While a burst of edits is unsent, positions would not match.
        if self.doc.lsp.is_pending() {
            return;
        }
        if let Occurrences::Settling { at, since } = self.occurrences
            && since.elapsed() >= SETTLE
        {
            let pos = self.cursor_pos();
            let asked =
                self.lsp_path().is_some() && self.ask(Want::Marks(at), Ask::Highlights(pos));
            self.occurrences = match asked {
                true => Occurrences::Asked(at),
                false => Occurrences::ByWord(at),
            };
        }
        if self.lsp_path().is_none() {
            return;
        }
        let stamp = self.stamp();
        let doc = self.doc.id;
        let asking = |a: &App, f: fn(&Want) -> bool| {
            a.intel.waiting.iter().any(|w| w.doc == doc && f(&w.want))
        };
        if self.doc_settings().semantic_tokens
            && !self.doc.tokens.fits(stamp)
            && !asking(self, |w| matches!(w, Want::Tokens(_)))
        {
            self.ask(Want::Tokens(stamp), Ask::Tokens);
        }
        if self.doc_settings().color_swatches
            && !self.doc.colors.fits(stamp)
            && !asking(self, |w| matches!(w, Want::Colors(_)))
        {
            self.ask(Want::Colors(stamp), Ask::Colors);
        }
    }

    pub(crate) fn marks_timeout(&self) -> Option<Duration> {
        match &self.occurrences {
            // Unsent edits have their own timer, and this runs after it.
            Occurrences::Settling { since, .. } if !self.doc.lsp.is_pending() => {
                Some(SETTLE.saturating_sub(since.elapsed()))
            }
            _ => None,
        }
    }

    pub(crate) fn on_highlights(&mut self, at: At, found: &[Highlight]) {
        if self.occurrences != Occurrences::Asked(at) {
            return;
        }
        let buf = &self.doc.editor.buffer;
        let spans = found
            .iter()
            .map(|h| {
                let (a, b) = char_range(buf, h.range);
                (a, b, h.access)
            })
            .collect();
        self.occurrences = Occurrences::ByServer { at, spans };
    }

    pub(crate) fn no_highlights(&mut self, at: At) {
        if self.occurrences == Occurrences::Asked(at) {
            self.occurrences = Occurrences::ByWord(at);
        }
    }

    pub(crate) fn on_tokens(&mut self, stamp: Stamp, found: Vec<SemanticToken>) {
        let marks = found.into_iter().map(|t| Mark {
            line: t.line,
            start: t.start,
            end: t.end,
            what: (t.kind, t.modifiers),
        });
        self.doc.tokens.set(stamp, marks.collect());
        self.follow_edits();
    }

    pub(crate) fn on_colors(&mut self, stamp: Stamp, found: &[ColorAt]) {
        let marks = found.iter().map(|c| Mark {
            line: c.range.start.line,
            start: c.range.start.col,
            end: c.range.end.col,
            what: c.rgb,
        });
        self.doc.colors.set(stamp, marks.collect());
        self.follow_edits();
    }

    pub(crate) fn follow_edits(&mut self) {
        let doc::Doc {
            tokens,
            colors,
            editor,
            ..
        } = &mut self.doc;
        tokens.follow(&editor.buffer);
        colors.follow(&editor.buffer);
    }

    /// The server's styles on `line`.
    pub(crate) fn token_styles(&self, line: usize) -> Vec<StyleSpan> {
        if !self.doc_settings().semantic_tokens {
            return Vec::new();
        }
        let marks = self.doc.tokens.on_line(line).iter();
        marks
            .map(|m| (m.start, m.end, self.theme.token_style(m.what.0, &m.what.1)))
            .collect()
    }

    /// Uses of the symbol at the cursor on lines `first..last` (chars).
    pub(crate) fn occurrences_in(
        &mut self,
        first: usize,
        last: usize,
    ) -> Vec<(usize, usize, Access)> {
        let Some(now) = self.marked_word() else {
            return Vec::new();
        };
        let buf = &self.doc.editor.buffer;
        match &self.occurrences {
            Occurrences::ByServer { at, spans } if *at == now => {
                let lines = |s: &&(usize, usize, Access)| {
                    (first..last).contains(&buf.char_to_line(s.0.min(buf.len_chars())))
                };
                spans.iter().filter(lines).copied().collect()
            }
            Occurrences::ByWord(at) if *at == now => {
                let word: Vec<char> = (at.start..at.end).filter_map(|i| buf.char_at(i)).collect();
                let Some(syn) = &mut self.doc.syntax else {
                    return Vec::new();
                };
                let doc::Shown::Tree { text, .. } = &syn.shown else {
                    return Vec::new();
                };
                let spans = syn.hl.highlights(text, first, last);
                let found: Vec<_> = (first..last)
                    .flat_map(|l| {
                        let hl = spans.get(l - first).map_or(&[][..], Vec::as_slice);
                        let base = buf.line_to_char(l);
                        let n = word.len();
                        words_like(&buf.line_text(l), &word, hl)
                            .into_iter()
                            .map(move |s| (base + s, base + s + n, Access::Read))
                            .collect::<Vec<_>>()
                    })
                    .collect();
                // Alone, or a keyword / in a comment: nothing to point out.
                match found.len() > 1 && found.iter().any(|f| f.0 == at.start) {
                    true => found,
                    false => Vec::new(),
                }
            }
            _ => Vec::new(),
        }
    }
}

/// Where `word` stands in `text` as a whole name (char columns).
fn words_like(text: &str, word: &[char], hl: &[skink_syntax::Span]) -> Vec<usize> {
    let chars: Vec<char> = text.chars().collect();
    let named = |s: usize| {
        !hl.iter().any(|h| {
            h.start <= s
                && s < h.end
                && matches!(
                    h.hl,
                    Hl::Keyword | Hl::String | Hl::Comment | Hl::Number | Hl::Boolean
                )
        })
    };
    (0..(chars.len() + 1).saturating_sub(word.len()))
        .filter(|&s| {
            let e = s + word.len();
            chars[s] == word[0]
                && chars[s..e] == *word
                && (s == 0 || !is_word(chars[s - 1]))
                && chars.get(e).is_none_or(|c| !is_word(*c))
                && named(s)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use skink_core::Editor;

    #[test]
    fn marks_move_with_edits() {
        let stamp = Stamp {
            rev: 0,
            refreshes: 0,
        };
        // (chars replaced, with, what the marks "bb" and "dd" cover after)
        for (s, e, with, want) in [
            (0, 0, "xx", vec!["bb", "dd"]),
            (0, 1, "", vec!["bb", "dd"]),
            (0, 0, "\n", vec!["bb", "dd"]),
            (5, 5, "\n\n", vec!["bb", "dd"]),
            (2, 2, "zz", vec!["bb", "dd"]),
            (3, 3, "z", vec!["dd"]),
            (2, 8, "", vec!["dd"]),
            (2, 10, "", vec![]),
            (6, 6, "a\nb", vec!["bb", "dd"]),
        ] {
            let mut ed = Editor::new(Buffer::from_text("a bb\ncc dd\n"));
            let mark = |line, start| Mark {
                line,
                start,
                end: start + 2,
                what: (),
            };
            let mut held = Held::None;
            let stamp = Stamp {
                rev: ed.buffer.revision(),
                ..stamp
            };
            held.set(stamp, vec![mark(1, 3), mark(0, 2)]);
            ed.apply_edits(vec![(s, e, with.to_owned())]);
            held.follow(&ed.buffer);
            let got: Vec<String> = (0..ed.buffer.len_lines())
                .flat_map(|l| {
                    let text = ed.buffer.line_text(l);
                    let cut = |m: &Mark<()>| text.chars().skip(m.start).take(2).collect();
                    held.on_line(l).iter().map(cut).collect::<Vec<String>>()
                })
                .collect();
            assert_eq!(got, want, "{s}..{e} {with:?}");
        }
    }

    #[test]
    fn words_are_whole_names_outside_strings_and_comments() {
        let hl = [skink_syntax::Span {
            start: 12,
            end: 16,
            hl: Hl::String,
        }];
        for (text, want) in [
            ("x = x + xs", vec![0, 4]),
            ("_x x1 a.x", vec![8]),
            ("f(x, é, x); x", vec![2, 8]),
            ("", vec![]),
        ] {
            assert_eq!(words_like(text, &['x'], &hl), want, "{text}");
        }
    }

    #[test]
    fn only_names_are_drawn_as_mutable() {
        use ratatui::style::Modifier;
        let t = crate::theme::Theme::tokyo_night(true);
        for (kind, want) in [(TokenKind::Variable, true), (TokenKind::Other, false)] {
            let st = t.token_style(kind, &[TokenModifier::Mutable]);
            assert_eq!(st.add_modifier.contains(Modifier::UNDERLINED), want);
        }
    }
}
