//! Text drawn between the characters of a line that is not in the file:
//! inlay hints and colour swatches. The cursor, marks and mouse go through
//! the same [`Inline`] list, so columns on screen match the text.

use crate::App;
use crate::theme::Rgb;
use skink_core::{VRow, Wrap};
use unicode_width::UnicodeWidthStr;

/// `label` before char `col`, at cell `x` of the row as the text alone
/// would be drawn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inline {
    pub col: usize,
    pub x: usize,
    pub label: String,
    pub fg: Rgb,
    pub side: Side,
}

/// Where the cursor stands at an insert's own column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    /// On the character after it.
    Before,
    /// On its first cell: ghost text, which is yet to be typed.
    Ghost,
}

impl Inline {
    pub fn is_ghost(&self) -> bool {
        self.side == Side::Ghost
    }
}

/// Cells added before char `col` of the row.
pub fn shift(items: &[Inline], col: usize) -> usize {
    let before = items.iter().take_while(|i| i.col <= col);
    before.map(|i| i.label.width()).sum()
}

/// [`shift`] of the cursor itself.
pub fn cursor_shift(items: &[Inline], col: usize) -> usize {
    let before = items
        .iter()
        .filter(|i| i.col <= col && !(i.is_ghost() && i.col == col));
    before.map(|i| i.label.width()).sum()
}

/// What cell `x` of the row shows: an inserted label's char, or the cell of
/// the text alone.
#[derive(Debug, PartialEq, Eq)]
pub enum Hit {
    Label { col: usize },
    Text { x: usize },
}

pub fn hit(items: &[Inline], x: usize) -> Hit {
    let mut added = 0;
    for i in items {
        if x < i.x + added {
            break;
        }
        let w = i.label.width();
        if x < i.x + added + w {
            return Hit::Label { col: i.col };
        }
        added += w;
    }
    Hit::Text { x: x - added }
}

impl App {
    /// What is inserted into `line`, in order: (char column, label, colour).
    pub(crate) fn inline_labels(&self, line: usize) -> Vec<(usize, String, Rgb, Side)> {
        let t = &self.theme;
        let swatches = self.swatches(line).into_iter();
        let mut out: Vec<_> = swatches
            .map(|(col, rgb)| (col, "\u{25a0} ".to_owned(), rgb, Side::Before))
            .collect();
        let hints = self.inlays_on(line).into_iter();
        out.extend(hints.map(|(col, label)| (col, label, t.comment, Side::Before)));
        let ed = &self.doc.editor;
        if line == ed.cursor.line
            && let Some(text) = self.ghost_text()
        {
            let shown = text.replace('\t', &" ".repeat(ed.tab_width));
            out.push((ed.cursor.col, shown, t.comment, Side::Ghost));
        }
        out.sort_by_key(|i| i.0);
        out
    }

    /// What is inserted into one screen row; `x0` is the display column of
    /// its first cell. A wrapped row takes only what fits: its end must not
    /// be pushed off the screen.
    pub(crate) fn inlines(&self, r: &VRow, text: &str, x0: usize) -> Vec<Inline> {
        let labels = self.inline_labels(r.line);
        if labels.is_empty() {
            return Vec::new();
        }
        let ed = &self.doc.editor;
        let x_of = |col| crate::text::display_col(text, col, ed.tab_width);
        let len = text.chars().count();
        let mut room = match ed.wrap() {
            Wrap::Off => usize::MAX,
            Wrap::Words(w) | Wrap::Chars(w) => (w + x0).saturating_sub(x_of(r.end)),
        };
        labels
            .into_iter()
            .filter_map(|(col, label, fg, side)| {
                let col = col.min(len);
                let x = x_of(col).checked_sub(x0).filter(|_| r.holds(col))?;
                room = room.checked_sub(label.width())?;
                Some(Inline {
                    col,
                    x,
                    label,
                    fg,
                    side,
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_and_cells_agree() {
        // `a: #fff #000` with a swatch before each colour.
        let item = |col| Inline {
            col,
            x: col,
            label: "\u{25a0} ".into(),
            fg: (0, 0, 0),
            side: Side::Before,
        };
        let items = [item(3), item(8)];
        for (col, cell) in [(0, 0), (2, 2), (3, 5), (7, 9), (8, 12), (11, 15)] {
            assert_eq!(col + shift(&items, col), cell);
            assert_eq!(hit(&items, cell), Hit::Text { x: col });
        }
        for (cell, col) in [(3, 3), (4, 3), (10, 8), (11, 8)] {
            assert_eq!(hit(&items, cell), Hit::Label { col });
        }
    }
}
