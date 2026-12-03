use crate::{
    Buffer,
    history::{Edit, History},
};

/// Cursor position: 0-based line and char column.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Cursor {
    pub line: usize,
    pub col: usize,
}

/// Which side of a merge conflict to keep.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolution {
    Ours,
    Theirs,
    Both,
}

/// A `<<<<<<<` / `=======` / `>>>>>>>` block, as 0-based line numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Conflict {
    pub start: usize,
    /// First line of the `|||||||` base section (diff3), if any.
    pub base: Option<usize>,
    pub mid: usize,
    pub end: usize,
}

/// Things the editor asks the front end to do (prompts, exit).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    Quit,
    SaveAs,
    Find,
    /// The file changed on disk since it was read: ask before overwriting.
    ConfirmOverwrite,
    /// Writing was refused by the OS: offer a privileged save.
    SaveDenied,
}

/// Editing state for one buffer. UI-free.
#[derive(Debug)]
pub struct Editor {
    pub buffer: Buffer,
    pub cursor: Cursor,
    /// Other end of the selection, if any.
    pub anchor: Option<Cursor>,
    /// First visible line.
    pub scroll: usize,
    pub viewport_height: usize,
    pub request: Option<Request>,
    /// One-line status message ("Saved", errors).
    pub message: Option<String>,
    /// Internal register; the front end mirrors it to the system clipboard.
    pub clipboard: String,
    /// Set when `clipboard` changed and should be pushed to the system.
    pub clipboard_changed: bool,
    pub tab_width: usize,
    /// What Tab and smart indent insert (detected per file).
    pub indent: crate::smart::Indent,
    pub save_rules: crate::smart::SaveRules,
    /// Close brackets and quotes as they are typed ("autoclose" setting).
    pub auto_pairs: bool,
    /// Line-comment token for ToggleComment (set from the file type).
    pub comment: Option<&'static str>,
    /// What opens an indented block on Enter (set from the file type).
    pub blocks: crate::smart::BlockStart,
    pub last_search: String,
    /// Find-bar toggles, shared by Find, FindNext and FindPrevious.
    pub search_opts: crate::search::SearchOptions,
    pub(crate) want_col: usize,
    pub(crate) history: History,
    /// Extra cursors besides the primary (`cursor`/`anchor`): sorted,
    /// non-overlapping, never containing the primary. Empty = one cursor.
    pub(crate) secondary: Vec<crate::multi::Sel>,
    /// Undo grouping while one operation runs at every cursor.
    pub(crate) batch: crate::multi::Batch,
    /// Closed code folds (follow edits; see [`crate::fold`]).
    pub(crate) folds: crate::fold::Folds,
    /// Soft wrap (set by the front end from settings and the view width).
    pub(crate) wrap: crate::wrap::Wrap,
    /// Which row of the `scroll` line is at the top (wrapped view).
    pub scroll_row: usize,
    /// Up/Down's target column inside a wrapped row.
    pub(crate) want_x: crate::wrap::WantX,
}

/// What one mouse selection step covers (click, double click, triple click).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    Char,
    Word,
    Line,
}

/// A saved [`Editor::view`]: cursor, selection, extra cursors and scroll.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewState {
    cursor: Cursor,
    anchor: Option<Cursor>,
    scroll: usize,
    scroll_row: usize,
    want_col: usize,
    secondary: Vec<crate::multi::Sel>,
}

impl Editor {
    pub fn new(buffer: Buffer) -> Self {
        let indent = crate::smart::Indent::detect(&buffer).unwrap_or(crate::smart::Indent::Tabs);
        Self {
            buffer,
            cursor: Cursor::default(),
            anchor: None,
            scroll: 0,
            viewport_height: 24,
            request: None,
            message: None,
            clipboard: String::new(),
            clipboard_changed: false,
            tab_width: 4,
            indent,
            save_rules: crate::smart::SaveRules::default(),
            auto_pairs: true,
            comment: None,
            blocks: crate::smart::BlockStart::Brackets,
            last_search: String::new(),
            search_opts: crate::search::SearchOptions::default(),
            want_col: 0,
            history: History::default(),
            secondary: Vec::new(),
            batch: crate::multi::Batch::Single,
            folds: crate::fold::Folds::default(),
            wrap: crate::wrap::Wrap::Off,
            scroll_row: 0,
            want_x: crate::wrap::WantX::FromCursor,
        }
    }

    // ---- positions -------------------------------------------------------

    fn last_line(&self) -> usize {
        self.buffer.len_lines() - 1
    }

    /// Char index of a cursor position (clamped).
    pub fn idx(&self, c: Cursor) -> usize {
        let line = c.line.min(self.last_line());
        self.buffer.line_to_char(line) + c.col.min(self.buffer.line_len(line))
    }

    /// Bracket pair at (or just before) the cursor by plain character
    /// counting: `(open, close)` char indices. Used where there is no syntax
    /// tree; does not know about strings or comments. Scans at most
    /// `BRACKET_SCAN` chars each way.
    pub fn bracket_pair_plain(&self) -> Option<(usize, usize)> {
        const BRACKET_SCAN: usize = 100_000;
        let at = self.idx(self.cursor);
        let pair_from = |i: usize| -> Option<(usize, usize)> {
            let c = self.buffer.char_at(i)?;
            let (open, close, forward) = match c {
                '(' => ('(', ')', true),
                '[' => ('[', ']', true),
                '{' => ('{', '}', true),
                ')' => ('(', ')', false),
                ']' => ('[', ']', false),
                '}' => ('{', '}', false),
                _ => return None,
            };
            let mut depth = 0usize;
            if forward {
                let end = (i + BRACKET_SCAN).min(self.buffer.len_chars());
                for j in i..end {
                    match self.buffer.char_at(j) {
                        Some(x) if x == open => depth += 1,
                        Some(x) if x == close => {
                            depth -= 1;
                            if depth == 0 {
                                return Some((i, j));
                            }
                        }
                        _ => {}
                    }
                }
            } else {
                let start = i.saturating_sub(BRACKET_SCAN);
                for j in (start..=i).rev() {
                    match self.buffer.char_at(j) {
                        Some(x) if x == close => depth += 1,
                        Some(x) if x == open => {
                            depth -= 1;
                            if depth == 0 {
                                return Some((j, i));
                            }
                        }
                        _ => {}
                    }
                }
            }
            None
        };
        pair_from(at).or_else(|| pair_from(at.checked_sub(1)?))
    }

    pub fn cursor_at(&self, idx: usize) -> Cursor {
        let idx = idx.min(self.buffer.len_chars());
        let line = self.buffer.char_to_line(idx);
        Cursor {
            line,
            col: idx - self.buffer.line_to_char(line),
        }
    }

    pub fn cursor_idx(&self) -> usize {
        self.idx(self.cursor)
    }

    pub(crate) fn set_cursor_idx(&mut self, idx: usize) {
        self.cursor = self.cursor_at(idx);
        self.want_col = self.cursor.col;
        self.scroll_into_view();
    }

    /// Selection as an ordered char range, if non-empty.
    pub fn selection(&self) -> Option<(usize, usize)> {
        let a = self.idx(self.anchor?);
        let c = self.cursor_idx();
        (a != c).then(|| (a.min(c), a.max(c)))
    }

    pub fn selected_text(&self) -> Option<String> {
        self.selection().map(|(s, e)| self.buffer.slice(s, e))
    }

    // ---- view ------------------------------------------------------------

    /// Where this editor is looking: cursor, selections and scroll. A split
    /// pane keeps one of these per pane so two panes can show the same
    /// buffer with their own cursor.
    pub fn view(&self) -> ViewState {
        ViewState {
            cursor: self.cursor,
            anchor: self.anchor,
            scroll: self.scroll,
            scroll_row: self.scroll_row,
            want_col: self.want_col,
            secondary: self.secondary.clone(),
        }
    }

    /// Restore a [`ViewState`], clamped to the buffer as it is now (another
    /// pane may have edited it since the view was taken).
    pub fn set_view(&mut self, v: ViewState) {
        let last = self.buffer.len_lines().saturating_sub(1);
        let buffer = &self.buffer;
        let clamp = |c: Cursor| {
            let line = c.line.min(last);
            Cursor {
                line,
                col: c.col.min(buffer.line_len(line)),
            }
        };
        let cursor = clamp(v.cursor);
        self.anchor = v.anchor.map(clamp).filter(|a| *a != cursor);
        self.cursor = cursor;
        self.scroll = v.scroll.min(last);
        self.scroll_row = v.scroll_row;
        self.want_col = v.want_col;
        let n = self.buffer.len_chars();
        // Offsets of extra cursors are only trusted if all still fit.
        self.secondary = if v
            .secondary
            .iter()
            .all(|s| s.head <= n && s.anchor.is_none_or(|a| a <= n))
        {
            v.secondary
        } else {
            Vec::new()
        };
    }

    pub fn set_viewport_height(&mut self, h: usize) {
        let h = h.max(1);
        if h != self.viewport_height {
            self.viewport_height = h;
            self.scroll_into_view();
        }
    }

    pub fn scroll_into_view(&mut self) {
        if self.wrap != crate::wrap::Wrap::Off {
            return self.scroll_into_view_wrapped();
        }
        let h = self.viewport_height.max(1);
        if self.folds.is_empty() {
            if self.cursor.line < self.scroll {
                self.scroll = self.cursor.line;
            } else if self.cursor.line >= self.scroll + h {
                self.scroll = self.cursor.line + 1 - h;
            }
            return;
        }
        self.sync_folds();
        // A cursor that landed in a closed fold (goto, search) opens it.
        while self.folds.open_hiding(self.cursor.line) {}
        if let Some(f) = self.folds.hiding(self.scroll) {
            self.scroll = f.header;
        }
        if self.cursor.line < self.scroll {
            self.scroll = self.cursor.line;
            return;
        }
        // Count visible rows, not lines.
        let last = self.last_line();
        while self.folds.rows_between(self.scroll, self.cursor.line + 1) > h {
            match self.folds.next_visible(self.scroll, last) {
                Some(n) => self.scroll = n,
                None => break,
            }
        }
    }

    // ---- folds -------------------------------------------------------------

    /// Closed folds, caught up with the latest edits.
    pub fn folds(&self) -> &crate::fold::Folds {
        &self.folds
    }

    pub fn sync_folds(&mut self) {
        self.folds.sync(&self.buffer);
    }

    /// Fold or unfold the block at `line` (0-based).
    pub fn toggle_fold_at(&mut self, line: usize) {
        self.folds.toggle(&self.buffer, line);
        self.after_fold_change();
    }

    pub fn fold_all(&mut self) {
        self.folds.close_all(&self.buffer);
        self.after_fold_change();
    }

    pub fn unfold_all(&mut self) {
        self.folds.open_all();
    }

    /// Foldable spans from a language server, as of buffer revision `at`.
    pub fn set_fold_spans(&mut self, spans: &[(usize, usize)], at: u64) {
        self.folds.set_server_spans(&self.buffer, spans, at);
    }

    /// The language server has no foldable spans: indentation it is.
    pub fn fold_spans_unavailable(&mut self) {
        self.folds.server_has_none();
    }

    /// The span `line` would fold (server's, else by indentation).
    pub fn fold_range_at(&self, line: usize) -> Option<crate::fold::Fold> {
        self.folds.range_at(&self.buffer, line)
    }

    /// The cursor moves to the header of a fold that now hides it.
    fn after_fold_change(&mut self) {
        if let Some(f) = self.folds.hiding(self.cursor.line) {
            self.anchor = None;
            self.cursor = Cursor {
                line: f.header,
                col: self.cursor.col.min(self.buffer.line_len(f.header)),
            };
        }
        self.scroll_into_view();
    }

    /// Scroll the view (mouse wheel) without moving the cursor.
    pub fn scroll_by(&mut self, delta: isize) {
        if self.wrap != crate::wrap::Wrap::Off {
            return self.scroll_rows(delta);
        }
        let max = self.last_line();
        self.scroll = self.scroll.saturating_add_signed(delta).min(max);
    }

    /// Jump to a 1-based line/column, clamped to the buffer.
    pub fn goto(&mut self, line: Option<usize>, col: Option<usize>) {
        let line = line
            .map_or(0, |l| l.saturating_sub(1))
            .min(self.last_line());
        let col = col
            .map_or(0, |c| c.saturating_sub(1))
            .min(self.buffer.line_len(line));
        self.history.close();
        self.secondary.clear();
        self.anchor = None;
        self.cursor = Cursor { line, col };
        self.want_col = col;
        self.scroll_into_view();
    }

    // ---- movement --------------------------------------------------------

    /// Move the cursor, extending the selection if `select`.
    pub(crate) fn move_to(&mut self, target: Cursor, select: bool, keep_want: bool) {
        self.history.close();
        if select {
            self.anchor.get_or_insert(self.cursor);
        } else {
            self.anchor = None;
        }
        let line = target.line.min(self.last_line());
        self.cursor = Cursor {
            line,
            col: target.col.min(self.buffer.line_len(line)),
        };
        if !keep_want {
            self.want_col = self.cursor.col;
        }
        self.scroll_into_view();
    }

    pub fn move_vertical(&mut self, delta: isize, select: bool) {
        if self.wrap != crate::wrap::Wrap::Off {
            return self.move_rows(delta, select);
        }
        let line = if self.folds.is_empty() {
            self.cursor.line.saturating_add_signed(delta)
        } else {
            // Step over closed folds: each counts as one line.
            self.sync_folds();
            let last = self.last_line();
            let mut l = self.cursor.line;
            for _ in 0..delta.unsigned_abs() {
                let next = if delta > 0 {
                    self.folds.next_visible(l, last)
                } else {
                    self.folds.prev_visible(l)
                };
                match next {
                    Some(n) => l = n,
                    None => break,
                }
            }
            l
        };
        let line = line.min(self.last_line());
        // Moving up from the first line goes to column 0, down from the
        // last line to its end (Micro behaviour).
        let target = if delta < 0 && self.cursor.line == 0 {
            Cursor { line: 0, col: 0 }
        } else if delta > 0 && self.cursor.line == self.last_line() {
            Cursor {
                line,
                col: usize::MAX,
            }
        } else {
            // Never land inside a grapheme cluster (emoji, accents).
            let idx = self.idx(Cursor {
                line,
                col: self.want_col,
            });
            let snapped = self.cursor_at(self.snap_grapheme(idx));
            Cursor {
                line,
                col: if snapped.col == self.want_col.min(self.buffer.line_len(line)) {
                    self.want_col
                } else {
                    snapped.col
                },
            }
        };
        let keep = target.col == self.want_col;
        self.move_to(target, select, keep);
    }

    pub fn move_left(&mut self, select: bool) {
        if !select && let Some((s, _)) = self.selection() {
            let c = self.cursor_at(s);
            return self.move_to(c, false, false);
        }
        let i = self.prev_grapheme(self.cursor_idx());
        let c = self.cursor_at(i);
        self.move_to(c, select, false);
    }

    pub fn move_right(&mut self, select: bool) {
        if !select && let Some((_, e)) = self.selection() {
            let c = self.cursor_at(e);
            return self.move_to(c, false, false);
        }
        let i = self.next_grapheme(self.cursor_idx());
        let c = self.cursor_at(i);
        self.move_to(c, select, false);
    }

    pub fn move_word_left(&mut self, select: bool) {
        let i = self.word_left(self.cursor_idx());
        let c = self.cursor_at(i);
        self.move_to(c, select, false);
    }

    pub fn move_word_right(&mut self, select: bool) {
        let i = self.word_right(self.cursor_idx());
        let c = self.cursor_at(i);
        self.move_to(c, select, false);
    }

    pub fn move_line_start(&mut self, select: bool) {
        let c = Cursor {
            line: self.cursor.line,
            col: 0,
        };
        self.move_to(c, select, false);
    }

    /// Home: first non-blank, toggling to column 0 (Micro's StartOfTextToggle).
    pub fn move_line_start_text(&mut self, select: bool) {
        // A continued row: its start first, then the line's.
        if let Some(col) = self.row_home() {
            let line = self.cursor.line;
            return self.move_to(Cursor { line, col }, select, false);
        }
        let text = self.buffer.line_text(self.cursor.line);
        let first = text.chars().take_while(|c| c.is_whitespace()).count();
        let col = if self.cursor.col == first { 0 } else { first };
        self.move_to(
            Cursor {
                line: self.cursor.line,
                col,
            },
            select,
            false,
        );
    }

    pub fn move_line_end(&mut self, select: bool) {
        if let Some(col) = self.row_end() {
            let line = self.cursor.line;
            return self.move_to(Cursor { line, col }, select, false);
        }
        let c = Cursor {
            line: self.cursor.line,
            col: usize::MAX,
        };
        self.move_to(c, select, false);
    }

    pub fn move_file_start(&mut self, select: bool) {
        self.move_to(Cursor::default(), select, false);
    }

    pub fn move_file_end(&mut self, select: bool) {
        let c = Cursor {
            line: usize::MAX,
            col: usize::MAX,
        };
        self.move_to(c, select, false);
    }

    pub fn select_all(&mut self) {
        self.history.close();
        self.anchor = Some(Cursor::default());
        self.cursor = Cursor {
            line: self.last_line(),
            col: usize::MAX,
        };
        self.cursor.col = self.buffer.line_len(self.cursor.line);
        self.scroll_into_view();
    }

    pub fn deselect(&mut self) {
        self.anchor = None;
        self.message = None;
    }

    /// Place the cursor from a mouse position (0-based line/col).
    pub fn click(&mut self, line: usize, col: usize, extend: bool) {
        self.secondary.clear();
        self.move_to(Cursor { line, col }, extend, false);
    }

    /// The whole `unit` at a char index.
    fn unit_span(&self, idx: usize, unit: Unit) -> (usize, usize) {
        let c = self.cursor_at(idx);
        match unit {
            Unit::Char => (idx, idx),
            Unit::Line => {
                let start = self.idx(Cursor {
                    line: c.line,
                    col: 0,
                });
                let end = if c.line < self.last_line() {
                    self.idx(Cursor {
                        line: c.line + 1,
                        col: 0,
                    })
                } else {
                    self.buffer.len_chars()
                };
                (start, end)
            }
            // A run of one kind of character, inside its line. At the end
            // of the line: the last run.
            Unit::Word => {
                let line_start = self.idx(Cursor {
                    line: c.line,
                    col: 0,
                });
                let line_end = line_start + self.buffer.line_len(c.line);
                let idx = idx.min(line_end.saturating_sub(1)).max(line_start);
                let class = |i: usize| self.buffer.char_at(i).map(Self::class);
                let k = class(idx);
                let (mut s, mut e) = (idx, idx);
                while s > line_start && class(s - 1) == k {
                    s -= 1;
                }
                while e < line_end && class(e) == k {
                    e += 1;
                }
                (s, e)
            }
        }
    }

    /// Double / triple click and the drag after it: select every `unit` from
    /// the one at `from` to the one at `to` (the cursor goes to `to`'s side).
    pub fn select_units(&mut self, from: Cursor, to: Cursor, unit: Unit) {
        self.secondary.clear();
        let (a, b) = (self.idx(from), self.idx(to));
        let ((a0, a1), (b0, b1)) = (self.unit_span(a, unit), self.unit_span(b, unit));
        let (anchor, cursor) = if b < a { (a1, b0) } else { (a0, b1) };
        self.move_to(self.cursor_at(anchor), false, false);
        self.move_to(self.cursor_at(cursor), true, false);
    }

    fn class(c: char) -> u8 {
        if c.is_alphanumeric() || c == '_' {
            0
        } else if c.is_whitespace() {
            1
        } else {
            2
        }
    }

    fn word_left(&self, mut i: usize) -> usize {
        while i > 0
            && self
                .buffer
                .char_at(i - 1)
                .is_some_and(|c| Self::class(c) == 1)
        {
            i -= 1;
        }
        if let Some(k) = i
            .checked_sub(1)
            .and_then(|j| self.buffer.char_at(j))
            .map(Self::class)
        {
            while i > 0
                && self
                    .buffer
                    .char_at(i - 1)
                    .is_some_and(|c| Self::class(c) == k)
            {
                i -= 1;
            }
        }
        i
    }

    fn word_right(&self, mut i: usize) -> usize {
        let n = self.buffer.len_chars();
        while i < n && self.buffer.char_at(i).is_some_and(|c| Self::class(c) == 1) {
            i += 1;
        }
        if let Some(k) = self.buffer.char_at(i).map(Self::class) {
            while i < n && self.buffer.char_at(i).is_some_and(|c| Self::class(c) == k) {
                i += 1;
            }
        }
        i
    }

    // ---- editing ---------------------------------------------------------

    pub(crate) fn writable(&mut self) -> bool {
        if let crate::Access::ReadOnly(why) = self.buffer.access() {
            self.message = Some(why.reason().into());
            false
        } else {
            true
        }
    }

    /// Replace `[start, end)` with `text` and record it for undo.
    pub(crate) fn replace(
        &mut self,
        start: usize,
        end: usize,
        text: &str,
        typing: bool,
        into_open: bool,
    ) {
        let edit = Edit {
            at: start,
            removed: self.buffer.slice(start, end),
            inserted: text.to_owned(),
        };
        let before = self.cursor_idx();
        self.buffer.remove(start, end);
        self.buffer.insert(start, text);
        let after = start + text.chars().count();
        match self.batch {
            crate::multi::Batch::Multi { recorded: true } => {
                self.history.record_into_open(edit, after)
            }
            _ if into_open => self.history.record_into_open(edit, after),
            crate::multi::Batch::Multi { recorded: false } => {
                self.history.record(edit, before, after, false);
                self.batch = crate::multi::Batch::Multi { recorded: true };
            }
            crate::multi::Batch::Single => self.history.record(edit, before, after, typing),
        }
        self.anchor = None;
        self.set_cursor_idx(after);
    }

    /// Insert text at every cursor, replacing the selections.
    pub fn insert_text(&mut self, text: &str) {
        self.each_cursor(crate::multi::Scope::Cursors, |e, _| e.insert_one(text));
    }

    /// Insert text at the primary cursor, replacing its selection.
    pub(crate) fn insert_one(&mut self, text: &str) {
        if text.is_empty() || !self.writable() {
            return;
        }
        let text = if text.contains('\r') {
            text.replace("\r\n", "\n").replace('\r', "\n")
        } else {
            text.to_owned()
        };
        match self.selection() {
            Some((s, e)) => self.replace(s, e, &text, false, false),
            None => {
                let at = self.cursor_idx();
                let typing = text.chars().count() == 1 && text != "\n";
                self.replace(at, at, &text, typing, false);
            }
        }
    }

    /// A typed character at every cursor (auto-pairs and closer outdent
    /// apply; see `smart.rs`).
    pub fn insert_char(&mut self, c: char) {
        self.each_cursor(crate::multi::Scope::Cursors, |e, _| e.type_char(c));
    }

    pub fn insert_tab(&mut self) {
        if self.selection().is_some() {
            return self.indent_lines(true);
        }
        let unit = self.indent_unit();
        self.insert_text(&unit);
    }

    pub fn delete_selection(&mut self) -> bool {
        if !self.writable() {
            return false;
        }
        match self.selection() {
            Some((s, e)) => {
                self.replace(s, e, "", false, false);
                true
            }
            None => false,
        }
    }

    pub fn backspace(&mut self) {
        if self.delete_selection() || !self.writable() {
            return;
        }
        let i = self.cursor_idx();
        if self.empty_pair_at_cursor() {
            return self.replace(i - 1, i + 1, "", false, false);
        }
        if i > 0 {
            self.replace(self.prev_grapheme(i), i, "", false, false);
        }
    }

    pub fn delete_forward(&mut self) {
        if self.delete_selection() || !self.writable() {
            return;
        }
        let i = self.cursor_idx();
        if i < self.buffer.len_chars() {
            self.replace(i, self.next_grapheme(i), "", false, false);
        }
    }

    pub fn delete_word_left(&mut self) {
        if self.delete_selection() || !self.writable() {
            return;
        }
        let i = self.cursor_idx();
        let w = self.word_left(i);
        if w < i {
            self.replace(w, i, "", false, false);
        }
    }

    pub fn delete_word_right(&mut self) {
        if self.delete_selection() || !self.writable() {
            return;
        }
        let i = self.cursor_idx();
        let w = self.word_right(i);
        if w > i {
            self.replace(i, w, "", false, false);
        }
    }

    /// First and last line touched by the selection (or the cursor line).
    pub(crate) fn line_span(&self) -> (usize, usize) {
        match self.selection() {
            Some((s, e)) => {
                let (a, b) = (self.cursor_at(s), self.cursor_at(e));
                // A selection ending at column 0 does not include that line.
                let last = if b.col == 0 && b.line > a.line {
                    b.line - 1
                } else {
                    b.line
                };
                (a.line, last)
            }
            None => (self.cursor.line, self.cursor.line),
        }
    }

    /// Indent (or outdent) every line in the selection / the cursor line.
    pub fn indent_lines(&mut self, indent: bool) {
        if !self.writable() {
            return;
        }
        let (first, last) = self.line_span();
        let (anchor, cursor) = (self.anchor, self.cursor);
        let unit = self.indent_unit();
        // Column change per line (outdent removes what is there, up to one unit).
        let mut delta = vec![0isize; last - first + 1];
        let mut started = false;
        for line in (first..=last).rev() {
            let start = self.buffer.line_to_char(line);
            let (end, text) = if indent {
                (start, unit.clone())
            } else {
                let l = self.buffer.line_text(line);
                let n = if l.starts_with('\t') {
                    1
                } else {
                    l.chars()
                        .take(self.tab_width)
                        .take_while(|c| *c == ' ')
                        .count()
                };
                (start + n, String::new())
            };
            if !indent && end == start {
                continue;
            }
            delta[line - first] = text.chars().count() as isize - (end - start) as isize;
            self.replace(start, end, &text, false, started);
            started = true;
        }
        // Restore the selection, shifted by the change on its own line.
        let shift = |c: Cursor| -> Cursor {
            if c.line < first || c.line > last {
                return c;
            }
            let col = c.col.saturating_add_signed(delta[c.line - first]);
            Cursor { line: c.line, col }
        };
        let (new_cursor, new_anchor) = (shift(cursor), anchor.map(shift));
        self.cursor = new_cursor;
        self.anchor = new_anchor;
        self.want_col = self.cursor.col;
    }

    /// Swap the selected lines with their neighbour above (`up`) or below.
    pub fn move_lines(&mut self, up: bool) {
        if !self.writable() {
            return;
        }
        let (first, last) = self.line_span();
        if (up && first == 0) || (!up && last >= self.last_line()) {
            return;
        }
        let (lo, hi) = if up {
            (first - 1, last)
        } else {
            (first, last + 1)
        };
        let start = self.buffer.line_to_char(lo);
        let end = if hi < self.last_line() {
            self.buffer.line_to_char(hi + 1)
        } else {
            self.buffer.len_chars()
        };
        let trailing_nl = self.buffer.char_at(end.wrapping_sub(1)) == Some('\n') && end > start;
        let mut lines: Vec<String> = (lo..=hi).map(|l| self.buffer.line_text(l)).collect();
        if up {
            lines.rotate_left(1); // moved-from line goes below the block
        // block was [prev, sel...] -> [sel..., prev]
        } else {
            lines.rotate_right(1); // [sel..., next] -> [next, sel...]
        }
        let mut text = lines.join("\n");
        if trailing_nl {
            text.push('\n');
        }
        let (anchor, cursor) = (self.anchor, self.cursor);
        self.replace(start, end, &text, false, false);
        let d = if up { -1isize } else { 1 };
        // A selection ending at column 0 of the line below the block leaves
        // that line out; moving its end down can then pass the last line.
        let last = self.last_line();
        let moved = |c: Cursor| {
            let line = c.line.saturating_add_signed(d).min(last);
            Cursor {
                line,
                col: c.col.min(self.buffer.line_len(line)),
            }
        };
        let (new_cursor, new_anchor) = (moved(cursor), anchor.map(moved));
        self.cursor = new_cursor;
        self.anchor = new_anchor;
        self.scroll_into_view();
    }

    pub fn duplicate_line(&mut self) {
        if !self.writable() {
            return;
        }
        let (first, last) = self.line_span();
        let start = self.buffer.line_to_char(first);
        let end = if last < self.last_line() {
            self.buffer.line_to_char(last + 1)
        } else {
            self.buffer.len_chars()
        };
        let mut block = self.buffer.slice(start, end);
        if !block.ends_with('\n') {
            block.insert(0, '\n');
        }
        let (anchor, cursor) = (self.anchor, self.cursor);
        self.replace(end, end, &block, false, false);
        // Cursor and selection follow the copy.
        let lines = last - first + 1;
        self.cursor = Cursor {
            line: cursor.line + lines,
            col: cursor.col,
        };
        self.anchor = anchor.map(|c| Cursor {
            line: c.line + lines,
            col: c.col,
        });
        self.scroll_into_view();
    }

    // ---- clipboard -------------------------------------------------------

    fn set_clipboard(&mut self, text: String) {
        self.clipboard = text;
        self.clipboard_changed = true;
    }

    /// Copy the selection; returns false if there was none. With several
    /// cursors, their selections are copied one per line.
    pub fn copy(&mut self) -> bool {
        if !self.secondary.is_empty() {
            return self.copy_all();
        }
        // A file read from disk: a selection bigger than a slice may hold is
        // refused out loud, never copied in part.
        if let (Some(limit), Some((s, e))) = (self.buffer.slice_limit(), self.selection())
            && self.buffer.char_to_byte(e) - self.buffer.char_to_byte(s) > limit
        {
            self.message = Some(format!(
                "Selection too large to copy ({} MB; at most {} MB in the large-file view)",
                (self.buffer.char_to_byte(e) - self.buffer.char_to_byte(s)) >> 20,
                limit >> 20
            ));
            return false;
        }
        match self.selected_text() {
            Some(t) => {
                self.set_clipboard(t);
                true
            }
            None => false,
        }
    }

    pub fn copy_line(&mut self) {
        let (first, last) = self.line_span();
        let start = self.buffer.line_to_char(first);
        let end = if last < self.last_line() {
            self.buffer.line_to_char(last + 1)
        } else {
            self.buffer.len_chars()
        };
        let mut t = self.buffer.slice(start, end);
        if !t.ends_with('\n') {
            t.push('\n');
        }
        self.set_clipboard(t);
    }

    pub fn cut(&mut self) -> bool {
        if self.copy() {
            self.each_cursor(crate::multi::Scope::Cursors, |e, _| {
                e.delete_selection();
            });
            true
        } else {
            false
        }
    }

    pub fn cut_line(&mut self) {
        if !self.writable() {
            return;
        }
        self.copy_line();
        let (first, last) = self.line_span();
        let start = self.buffer.line_to_char(first);
        let end = if last < self.last_line() {
            self.buffer.line_to_char(last + 1)
        } else {
            self.buffer.len_chars()
        };
        // Cutting the final line (no trailing newline) also eats the newline before it.
        let start = if end == self.buffer.len_chars()
            && first > 0
            && !self.buffer.slice(start, end).ends_with('\n')
        {
            start - 1
        } else {
            start
        };
        self.replace(start, end, "", false, false);
    }

    /// Paste at every cursor. When the clipboard has exactly one line per
    /// cursor, each cursor gets its own line (round-trips a multi-cursor copy).
    pub fn paste(&mut self) {
        let t = self.clipboard.clone();
        let n = self.cursor_count();
        let parts: Vec<&str> = t.split('\n').collect();
        if n > 1 && parts.len() == n {
            self.each_cursor(crate::multi::Scope::Cursors, |e, rank| {
                e.insert_one(parts[rank])
            });
        } else {
            self.insert_text(&t);
        }
    }

    // ---- undo ------------------------------------------------------------

    /// Undo and redo steps, for keeping them after the file closes.
    pub fn history_steps(&self) -> (Vec<crate::history::Group>, Vec<crate::history::Group>) {
        self.history.steps()
    }

    /// Bring back saved steps. Only valid for the exact text they were
    /// saved with (the caller checks the file is unchanged); a step that
    /// does not fit clears the history when it is undone, never panics.
    pub fn restore_history(
        &mut self,
        undo: Vec<crate::history::Group>,
        redo: Vec<crate::history::Group>,
    ) {
        self.history.restore(undo, redo);
    }

    pub fn undo(&mut self) {
        let Some(g) = self.history.pop_undo() else {
            self.message = Some("Nothing to undo".into());
            return;
        };
        self.secondary.clear();
        // Replay last edit first; each must lie inside the text it was made
        // on. A step that does not (restored history for other text) clears
        // the history instead of panicking.
        let mut len = self.buffer.len_chars();
        for e in g.edits.iter().rev() {
            let n = e.inserted.chars().count();
            if e.at + n > len {
                return self.drop_bad_history();
            }
            len = len - n + e.removed.chars().count();
        }
        for e in g.edits.iter().rev() {
            self.buffer.remove(e.at, e.at + e.inserted.chars().count());
            self.buffer.insert(e.at, &e.removed);
        }
        self.anchor = None;
        self.set_cursor_idx(g.before.min(self.buffer.len_chars()));
        self.history.push_redo(g);
        self.buffer.recheck_clean();
    }

    fn drop_bad_history(&mut self) {
        self.history.restore(Vec::new(), Vec::new());
        self.message = Some("Undo history did not match the text and was cleared".into());
    }

    pub fn redo(&mut self) {
        let Some(g) = self.history.pop_redo() else {
            self.message = Some("Nothing to redo".into());
            return;
        };
        self.secondary.clear();
        let mut len = self.buffer.len_chars();
        for e in &g.edits {
            let n = e.removed.chars().count();
            if e.at + n > len {
                return self.drop_bad_history();
            }
            len = len - n + e.inserted.chars().count();
        }
        for e in &g.edits {
            self.buffer.remove(e.at, e.at + e.removed.chars().count());
            self.buffer.insert(e.at, &e.inserted);
        }
        self.anchor = None;
        self.set_cursor_idx(g.after.min(self.buffer.len_chars()));
        self.history.push_undo_keep_redo(g);
        self.buffer.recheck_clean();
    }

    // ---- merge conflicts -------------------------------------------------

    /// All conflict blocks in the buffer, in order.
    pub fn conflicts(&self) -> Vec<Conflict> {
        let mut out = Vec::new();
        let (mut start, mut base, mut mid) = (None, None, None);
        // Runs on every revision for highlighting, so it must not allocate
        // per line: marker lines are recognised by prefix only.
        let b = &self.buffer;
        for i in 0..b.len_lines() {
            if b.line_starts_with(i, "<<<<<<<") {
                (start, base, mid) = (Some(i), None, None);
            } else if start.is_some() && mid.is_none() && b.line_starts_with(i, "|||||||") {
                base = Some(i);
            } else if start.is_some()
                && mid.is_none()
                && b.line_starts_with(i, "=======")
                && b.line_len(i) == 7
            {
                mid = Some(i);
            } else if b.line_starts_with(i, ">>>>>>>") {
                if let (Some(s), Some(m)) = (start, mid) {
                    out.push(Conflict {
                        start: s,
                        base,
                        mid: m,
                        end: i,
                    });
                }
                (start, base, mid) = (None, None, None);
            }
        }
        out
    }

    /// Move to the next/previous conflict (wrapping); false if there is none.
    pub fn goto_conflict(&mut self, forward: bool) -> bool {
        let all = self.conflicts();
        let cur = self.cursor.line;
        let pick = if forward {
            all.iter().find(|c| c.start > cur).or(all.first())
        } else {
            all.iter().rev().find(|c| c.start < cur).or(all.last())
        };
        match pick {
            Some(c) => {
                let line = c.start;
                self.secondary.clear();
                self.history.close();
                self.anchor = None;
                self.cursor = Cursor { line, col: 0 };
                self.want_col = 0;
                self.scroll_into_view();
                true
            }
            None => {
                self.message = Some("No merge conflicts".into());
                false
            }
        }
    }

    /// Replace the conflict under the cursor with one side (or both).
    pub fn resolve_conflict(&mut self, choice: Resolution) -> bool {
        if !self.writable() {
            return false;
        }
        let line = self.cursor.line;
        let Some(c) = self
            .conflicts()
            .into_iter()
            .find(|c| c.start <= line && line <= c.end)
        else {
            self.message = Some("Cursor is not inside a merge conflict".into());
            return false;
        };
        let lines = |a: usize, b: usize| -> String {
            (a..b)
                .map(|i| format!("{}\n", self.buffer.line_text(i)))
                .collect()
        };
        let ours = lines(c.start + 1, c.base.unwrap_or(c.mid));
        let theirs = lines(c.mid + 1, c.end);
        let text = match choice {
            Resolution::Ours => ours,
            Resolution::Theirs => theirs,
            Resolution::Both => ours + &theirs,
        };
        let from = self.buffer.line_to_char(c.start);
        let to = if c.end < self.last_line() {
            self.buffer.line_to_char(c.end + 1)
        } else {
            self.buffer.len_chars()
        };
        // The last line of the buffer has no newline to keep.
        let text = if c.end >= self.last_line() {
            text.trim_end_matches('\n').to_owned()
        } else {
            text
        };
        self.replace(from, to, &text, false, false);
        self.cursor = self.cursor_at(from);
        self.want_col = 0;
        true
    }

    // ---- files & search --------------------------------------------------

    pub fn save(&mut self) {
        self.save_with(false);
    }

    /// Save; `overwrite` skips the "changed on disk" check (the user agreed).
    pub fn save_with(&mut self, overwrite: bool) {
        if self.buffer.path().is_none() {
            self.request = Some(Request::SaveAs);
            return;
        }
        self.tidy(crate::smart::Tidy::All);
        if !overwrite && self.buffer.disk_change() == Some(crate::DiskChange::Modified) {
            self.request = Some(Request::ConfirmOverwrite);
            return;
        }
        match self.buffer.save() {
            Ok(()) => {
                let name = self
                    .buffer
                    .path()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default();
                self.message = Some(format!("Saved {name}"));
            }
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                self.message = Some("Save failed: permission denied".into());
                self.request = Some(Request::SaveDenied);
            }
            Err(e) => self.message = Some(format!("Save failed: {e}")),
        }
        self.history.close();
    }

    /// Replace the text with `fresh` (the file as it is now on disk) as one
    /// undoable edit; the buffer is clean afterwards.
    /// Start a run of edits that [`group_since`](Self::group_since) turns
    /// into one undo step.
    pub fn undo_mark(&mut self) -> usize {
        self.history.close();
        self.history.len()
    }

    /// Make everything recorded since `mark` a single undo step.
    pub fn group_since(&mut self, mark: usize) {
        self.history.merge_from(mark);
    }

    pub fn reload(&mut self, fresh: &str) {
        self.set_text(fresh);
        self.buffer.mark_synced();
    }

    /// Replace the whole text as one undoable edit covering only the span
    /// that differs, so cursors before the change stay put.
    pub fn set_text(&mut self, fresh: &str) {
        let old = self.buffer.text();
        let prefix: usize = old
            .chars()
            .zip(fresh.chars())
            .take_while(|(a, b)| a == b)
            .count();
        let (old_n, new_n) = (old.chars().count(), fresh.chars().count());
        let max_suffix = old_n.min(new_n) - prefix;
        let suffix = old
            .chars()
            .rev()
            .zip(fresh.chars().rev())
            .take(max_suffix)
            .take_while(|(a, b)| a == b)
            .count();
        if prefix + suffix == old_n && prefix + suffix == new_n {
            return;
        }
        let keep = self.cursor;
        let inserted: String = fresh
            .chars()
            .skip(prefix)
            .take(new_n - prefix - suffix)
            .collect();
        self.secondary.clear();
        self.history.close();
        self.replace(prefix, old_n - suffix, &inserted, false, false);
        self.history.close();
        let last = self.buffer.len_lines() - 1;
        let line = keep.line.min(last);
        self.cursor = Cursor {
            line,
            col: keep.col.min(self.buffer.line_len(line)),
        };
    }

    /// Rewrite every line's indentation with tabs or spaces, same columns.
    pub fn reindent(&mut self, to: crate::smart::Indent) {
        let w = self.tab_width.max(1);
        let edits = (0..self.buffer.len_lines())
            .filter_map(|l| {
                let line = self.buffer.line_text(l);
                let old: String = line.chars().take_while(|c| " \t".contains(*c)).collect();
                let cols = old.chars().fold(0, |n, c| match c {
                    '\t' => (n / w + 1) * w,
                    _ => n + 1,
                });
                let new = match to {
                    crate::smart::Indent::Spaces => " ".repeat(cols),
                    crate::smart::Indent::Tabs => "\t".repeat(cols / w) + &" ".repeat(cols % w),
                };
                let at = self.buffer.line_to_char(l);
                (new != old).then(|| (at, at + old.len(), new))
            })
            .collect();
        self.apply_edits(edits);
        self.indent = to;
    }

    /// Apply non-overlapping edits given as char `(start, end, text)` against
    /// the current text (an LSP format result, a code action) as one undo
    /// step. The cursor keeps its place relative to the surrounding text.
    pub fn apply_edits(&mut self, mut edits: Vec<(usize, usize, String)>) {
        if edits.is_empty() || !self.writable() {
            return;
        }
        edits.sort_by_key(|e| std::cmp::Reverse((e.0, e.1)));
        let mut cur = self.cursor_idx();
        self.secondary.clear();
        self.history.close();
        for (n, (start, end, text)) in edits.iter().enumerate() {
            let new_len = text.chars().count();
            if *end <= cur {
                cur = (cur + new_len).saturating_sub(end - start);
            } else if *start < cur {
                cur = start + new_len;
            }
            self.replace(*start, *end, text, false, n > 0);
        }
        self.history.close();
        self.anchor = None;
        self.set_cursor_idx(cur.min(self.buffer.len_chars()));
    }

    /// Replace every literal, case-sensitive occurrence of `query` with
    /// `with`, inside the selection when there is one, else in the whole
    /// buffer. One undo step. Returns the number of replacements.
    pub fn replace_all(&mut self, query: &str, with: &str) -> usize {
        if query.is_empty() || !self.writable() {
            return 0;
        }
        let (lo, hi) = self.selection().unwrap_or((0, self.buffer.len_chars()));
        let text = self.buffer.slice(lo, hi);
        let qlen = query.chars().count();
        // Char offsets of the matches, from byte offsets in one pass.
        let mut hits = Vec::new();
        let (mut byte, mut chars) = (0, 0);
        for (b, _) in text.match_indices(query) {
            chars += text[byte..b].chars().count();
            byte = b;
            hits.push(lo + chars);
        }
        if hits.is_empty() {
            self.message = Some(format!("Not found: {query}"));
            return 0;
        }
        self.history.close();
        // Last to first, so earlier indices stay valid; one undo group.
        for (n, &at) in hits.iter().rev().enumerate() {
            self.replace(at, at + qlen, with, false, n > 0);
        }
        self.history.close();
        self.set_cursor_idx(hits[0]);
        hits.len()
    }

    /// Find `query` after/before the selection with wrap-around, using the
    /// find-bar options (`search_opts`), and select it.
    pub fn find(&mut self, query: &str, forward: bool) -> bool {
        if query.is_empty() {
            return false;
        }
        self.last_search = query.to_owned();
        let re = match self.search_opts.compile(query) {
            Ok(re) => re,
            Err(e) => {
                self.message = Some(format!("Bad regex: {e}"));
                return false;
            }
        };
        if self.select_next_match(&re, forward) {
            return true;
        }
        self.message = Some(format!("Not found: {query}"));
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reindent_keeps_columns() {
        use crate::smart::Indent::{Spaces, Tabs};
        for (text, to, want) in [
            ("\ta\n  \tb\nc", Spaces, "    a\n    b\nc"),
            ("    a\n      b\n", Tabs, "\ta\n\t  b\n"),
            ("\ta x\ty", Tabs, "\ta x\ty"),
        ] {
            let mut e = Editor::new(Buffer::from_text(text));
            e.reindent(to);
            assert_eq!(e.buffer.text(), want);
            assert_eq!(e.indent, to);
        }
    }

    #[test]
    fn apply_edits_is_one_undo_step_and_keeps_the_cursor() {
        let mut e = Editor::new(Buffer::from_text("let  x=1;\nfoo"));
        e.goto(Some(2), Some(4)); // 1-based: after "foo"
        e.apply_edits(vec![(4, 5, String::new()), (6, 7, " = ".into())]);
        assert_eq!(e.buffer.text(), "let x = 1;\nfoo");
        assert_eq!((e.cursor.line, e.cursor.col), (1, 3));
        e.undo();
        assert_eq!(e.buffer.text(), "let  x=1;\nfoo");
    }

    #[test]
    fn undo_back_to_the_saved_text_is_not_modified() {
        let mut e = Editor::new(Buffer::from_text("abc"));
        e.insert_char('z');
        assert!(e.buffer.is_dirty());
        e.undo();
        assert!(!e.buffer.is_dirty(), "same text as on disk");
        e.redo();
        assert!(e.buffer.is_dirty());
        e.undo();
        e.insert_char('y');
        assert!(e.buffer.is_dirty());
    }

    #[test]
    fn reload_is_one_undo_step_and_clean() {
        let mut e = Editor::new(Buffer::from_text("one\ntwo\nthree\n"));
        e.goto(Some(3), Some(3));
        e.reload("one\n2\nthree\n");
        assert_eq!(e.buffer.text(), "one\n2\nthree\n");
        assert!(!e.buffer.is_dirty());
        assert_eq!((e.cursor.line, e.cursor.col), (2, 2));
        e.undo();
        assert_eq!(e.buffer.text(), "one\ntwo\nthree\n");
    }

    #[test]
    fn replace_all_is_one_undo_step_and_respects_the_selection() {
        let mut e = ed("aXbXc\nX");
        assert_eq!(e.replace_all("X", "--"), 3);
        assert_eq!(e.buffer.text(), "a--b--c\n--");
        e.undo();
        assert_eq!(e.buffer.text(), "aXbXc\nX");
        // Only inside the selection (first line).
        e.click(0, 0, false);
        e.click(0, 5, true);
        assert_eq!(e.replace_all("X", "é"), 2);
        assert_eq!(e.buffer.text(), "aébéc\nX");
    }

    fn ed(text: &str) -> Editor {
        Editor::new(Buffer::from_text(text))
    }

    fn at(e: &mut Editor, line: usize, col: usize) {
        e.goto(Some(line + 1), Some(col + 1));
    }

    #[test]
    fn vertical_move_remembers_column() {
        let mut e = ed("long line\nx\nlong line");
        e.goto(Some(1), Some(6));
        e.move_vertical(1, false);
        assert_eq!(e.cursor, Cursor { line: 1, col: 1 });
        e.move_vertical(1, false);
        assert_eq!(e.cursor, Cursor { line: 2, col: 5 });
    }

    #[test]
    fn left_right_wrap_lines() {
        let mut e = ed("ab\ncd");
        e.goto(Some(1), Some(3));
        e.move_right(false);
        assert_eq!(e.cursor, Cursor { line: 1, col: 0 });
        e.move_left(false);
        assert_eq!(e.cursor, Cursor { line: 0, col: 2 });
    }

    #[test]
    fn scroll_follows_cursor() {
        let mut e = ed(&"x\n".repeat(50));
        e.set_viewport_height(10);
        e.move_vertical(20, false);
        assert_eq!(e.scroll, 11);
        e.move_vertical(-20, false);
        assert_eq!(e.scroll, 0);
    }

    #[test]
    fn goto_clamps() {
        let mut e = ed("ab\ncd");
        e.goto(Some(99), Some(99));
        assert_eq!(e.cursor, Cursor { line: 1, col: 2 });
    }

    #[test]
    fn typing_backspace_and_undo_redo() {
        let mut e = ed("");
        for c in "hello".chars() {
            e.insert_char(c);
        }
        assert_eq!(e.buffer.text(), "hello");
        e.backspace();
        assert_eq!(e.buffer.text(), "hell");
        e.undo(); // undo the backspace
        assert_eq!(e.buffer.text(), "hello");
        e.undo(); // typing run is one step
        assert_eq!(e.buffer.text(), "");
        e.redo();
        assert_eq!(e.buffer.text(), "hello");
        assert_eq!(e.cursor, Cursor { line: 0, col: 5 });
        assert!(e.buffer.is_dirty());
    }

    #[test]
    fn selection_replace_and_delete() {
        let mut e = ed("hello world");
        e.goto(Some(1), Some(1));
        e.move_word_right(true);
        assert_eq!(e.selected_text().as_deref(), Some("hello"));
        e.insert_char('X');
        assert_eq!(e.buffer.text(), "X world");
        e.select_all();
        e.backspace();
        assert_eq!(e.buffer.text(), "");
        e.undo();
        assert_eq!(e.buffer.text(), "X world");
    }

    #[test]
    fn saving_tidies_the_text_as_its_rules_say() {
        use crate::smart::{SaveRules, Tidy};
        let (all, live) = (Tidy::All, Tidy::NotCursorLine);
        for (text, trim, final_newline, lines, want) in [
            ("a  \n\tb\t \n", true, false, all, "a\n\tb\n"),
            ("a  \nb  ", true, true, live, "a  \nb\n"),
            ("a  \nb", false, true, all, "a  \nb\n"),
            ("a\n   ", true, true, all, "a\n"),
            ("", true, true, all, ""),
            ("a  ", false, false, all, "a  "),
        ] {
            let mut e = Editor::new(Buffer::from_text(text));
            e.save_rules = SaveRules {
                eol: None,
                trim,
                final_newline,
            };
            e.tidy(lines);
            assert_eq!(e.buffer.text(), want, "{text:?}");
            e.undo();
            assert_eq!(e.buffer.text(), text, "one undo step");
        }
        let mut e = Editor::new(Buffer::from_text("a\r\nb\r\n"));
        e.save_rules.eol = Some(crate::LineEnding::Lf);
        e.tidy(all);
        assert_eq!(e.buffer.encoded(), b"a\nb\n");
    }

    #[test]
    fn newline_keeps_indent() {
        let mut e = ed("\tfoo");
        e.move_file_end(false);
        e.insert_newline();
        assert_eq!(e.buffer.text(), "\tfoo\n\t");
    }

    #[test]
    fn indent_and_outdent_selection() {
        let mut e = ed("a\nb\nc");
        e.select_all();
        e.indent_lines(true);
        assert_eq!(e.buffer.text(), "\ta\n\tb\n\tc");
        e.indent_lines(false);
        assert_eq!(e.buffer.text(), "a\nb\nc");
        e.undo();
        assert_eq!(e.buffer.text(), "\ta\n\tb\n\tc");
        e.undo();
        assert_eq!(e.buffer.text(), "a\nb\nc");
    }

    #[test]
    fn move_lines_up_and_down() {
        let mut e = ed("a\nb\nc\n");
        at(&mut e, 1, 0);
        e.move_lines(true);
        assert_eq!(e.buffer.text(), "b\na\nc\n");
        assert_eq!(e.cursor.line, 0);
        e.move_lines(false);
        e.move_lines(false);
        assert_eq!(e.buffer.text(), "a\nc\nb\n");
        assert_eq!(e.cursor.line, 2);
    }

    #[test]
    fn duplicate_keeps_the_selection_on_the_copy() {
        let mut e = ed("a\nb\nc");
        e.move_vertical(1, true); // select "a\n"
        e.duplicate_line();
        assert_eq!(e.buffer.text(), "a\na\nb\nc");
        assert_eq!(e.selected_text().as_deref(), Some("a\n"));
        assert_eq!(e.cursor.line, 2);
    }

    #[test]
    fn separator_lookalikes_are_not_conflict_markers() {
        let e = ed("<<<<<<< a\n=======x\nb\n=======\nc\n>>>>>>> b\n");
        let c = e.conflicts();
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].mid, 3);
        assert!(ed("======= \n").conflicts().is_empty());
    }

    #[test]
    fn duplicate_and_cut_line() {
        let mut e = ed("a\nb");
        e.duplicate_line();
        assert_eq!(e.buffer.text(), "a\na\nb");
        at(&mut e, 2, 0);
        e.cut_line();
        assert_eq!(e.buffer.text(), "a\na");
        assert_eq!(e.clipboard, "b\n");
        e.move_file_start(false);
        e.paste();
        assert_eq!(e.buffer.text(), "b\na\na");
    }

    #[test]
    fn cut_copy_paste_selection() {
        let mut e = ed("abc def");
        e.move_word_right(true);
        assert!(e.cut());
        assert_eq!(e.buffer.text(), " def");
        assert!(e.clipboard_changed);
        e.move_file_end(false);
        e.paste();
        assert_eq!(e.buffer.text(), " defabc");
    }

    #[test]
    fn word_motions() {
        let mut e = ed("foo.bar baz");
        e.move_word_right(false);
        assert_eq!(e.cursor.col, 3);
        e.move_word_right(false);
        assert_eq!(e.cursor.col, 4);
        e.move_word_right(false);
        assert_eq!(e.cursor.col, 7);
        e.move_word_left(false);
        assert_eq!(e.cursor.col, 4);
    }

    #[test]
    fn select_units_covers_words_and_lines() {
        let c = |line, col| Cursor { line, col };
        for (name, from, to, unit, want) in [
            ("word", c(0, 1), c(0, 1), Unit::Word, "foo_1"),
            ("at the end of a line", c(0, 9), c(0, 9), Unit::Word, "bar"),
            ("punctuation", c(1, 1), c(1, 1), Unit::Word, "->"),
            (
                "drag right by words",
                c(0, 1),
                c(0, 7),
                Unit::Word,
                "foo_1 bar",
            ),
            (
                "drag left keeps the first word",
                c(0, 7),
                c(0, 1),
                Unit::Word,
                "foo_1 bar",
            ),
            (
                "line with its newline",
                c(0, 3),
                c(0, 3),
                Unit::Line,
                "foo_1 bar\n",
            ),
            ("last line", c(1, 0), c(1, 0), Unit::Line, "x->y"),
            (
                "lines upwards",
                c(1, 2),
                c(0, 2),
                Unit::Line,
                "foo_1 bar\nx->y",
            ),
        ] {
            let mut e = ed("foo_1 bar\nx->y");
            e.select_units(from, to, unit);
            assert_eq!(e.selected_text().as_deref(), Some(want), "{name}");
        }
        let mut e = ed("");
        e.select_units(c(0, 0), c(0, 0), Unit::Word);
        assert_eq!(e.selected_text(), None, "empty buffer");
    }

    #[test]
    fn find_wraps_and_selects() {
        let mut e = ed("one two\nthree two");
        assert!(e.find("two", true));
        assert_eq!(e.selected_text().as_deref(), Some("two"));
        assert_eq!(e.cursor, Cursor { line: 0, col: 7 });
        assert!(e.find("two", true));
        assert_eq!(e.cursor, Cursor { line: 1, col: 9 });
        assert!(e.find("two", true)); // wraps
        assert_eq!(e.cursor, Cursor { line: 0, col: 7 });
        assert!(e.find("two", false));
        assert_eq!(e.cursor, Cursor { line: 1, col: 9 });
        assert!(!e.find("zzz", true));
    }

    const MERGED: &str = "a\n<<<<<<< HEAD\nours1\nours2\n=======\ntheirs1\n>>>>>>> branch\nz\n<<<<<<< HEAD\nx\n||||||| base\nb\n=======\ny\n>>>>>>> branch\n";

    #[test]
    fn finds_conflicts_including_diff3() {
        let e = ed(MERGED);
        let c = e.conflicts();
        assert_eq!(c.len(), 2);
        assert_eq!((c[0].start, c[0].mid, c[0].end, c[0].base), (1, 4, 6, None));
        assert_eq!(
            (c[1].start, c[1].base, c[1].mid, c[1].end),
            (8, Some(10), 12, 14)
        );
    }

    #[test]
    fn conflict_navigation_wraps() {
        let mut e = ed(MERGED);
        assert!(e.goto_conflict(true));
        assert_eq!(e.cursor.line, 1);
        e.goto_conflict(true);
        assert_eq!(e.cursor.line, 8);
        e.goto_conflict(true); // wraps
        assert_eq!(e.cursor.line, 1);
        e.goto_conflict(false); // wraps backwards
        assert_eq!(e.cursor.line, 8);
        assert!(!ed("clean").goto_conflict(true));
    }

    #[test]
    fn resolve_ours_theirs_both_with_undo() {
        let mut e = ed(MERGED);
        e.goto_conflict(true);
        assert!(e.resolve_conflict(Resolution::Ours));
        assert!(e.buffer.text().starts_with("a\nours1\nours2\nz\n<<<<<<<"));
        e.goto_conflict(true);
        assert!(e.resolve_conflict(Resolution::Theirs));
        assert_eq!(e.buffer.text(), "a\nours1\nours2\nz\ny\n");
        e.undo();
        e.undo();
        assert_eq!(e.buffer.text(), MERGED);
        e.move_file_start(false);
        e.goto_conflict(true);
        e.resolve_conflict(Resolution::Both);
        assert!(e.buffer.text().starts_with("a\nours1\nours2\ntheirs1\nz\n"));
        assert!(!ed("plain").resolve_conflict(Resolution::Ours));
    }

    #[test]
    fn read_only_blocks_edits() {
        let b = Buffer::open(&std::env::temp_dir()).unwrap(); // directory listing
        assert!(b.is_read_only());
        let before = b.text();
        let mut e = Editor::new(b);
        e.insert_char('a');
        assert_eq!(e.buffer.text(), before);
        assert!(e.message.is_some());
    }
}
