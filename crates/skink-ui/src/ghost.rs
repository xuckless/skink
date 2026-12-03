//! Ghost text: a suggestion for the rest of the line, drawn grey after the
//! cursor. It comes from a language server (`textDocument/inlineCompletion`)
//! or a local llama.cpp server (`/infill`); off unless `"ghosttext"` names
//! one.

use crate::App;
use crate::doc::{DocId, DocKind};
use crate::intel::{Popup, SnippetSession, Want, char_range, is_word};
use crate::lsp::Ask;
use skink_config::{Key, KeySpec};
use skink_lsp::InlineCompletion;
use std::sync::mpsc;
use std::time::{Duration, Instant};

const SETTLE: Duration = Duration::from_millis(200);
/// Text around the cursor a local model gets (chars).
const BEFORE: usize = 6000;
const AFTER: usize = 2000;
const MAX_REPLY: usize = 256 << 10;
const REPLY_WITHIN: Duration = Duration::from_secs(8);

/// A cursor in one version of one document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct At {
    doc: DocId,
    rev: u64,
    cursor: usize,
    len: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ghost {
    Unseen,
    /// Nothing to suggest here: no typing yet, no answer, or dismissed.
    Nothing(At),
    /// Waiting for a pause in typing.
    Settling {
        at: At,
        since: Instant,
    },
    Asked(At),
    Shown {
        at: At,
        text: String,
    },
}

impl Ghost {
    fn at(&self) -> Option<At> {
        match self {
            Ghost::Unseen => None,
            Ghost::Nothing(at)
            | Ghost::Settling { at, .. }
            | Ghost::Asked(at)
            | Ghost::Shown { at, .. } => Some(*at),
        }
    }
}

/// The local model's connection: one question at a time.
pub enum Model {
    Ready,
    Busy {
        at: At,
        told: Told,
        rx: mpsc::Receiver<Result<String, String>>,
    },
    /// Said so once; asked again quietly.
    Failed,
}

/// Whether the user knows the model does not answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Told {
    No,
    Yes,
}

impl App {
    fn ghost_at(&self) -> At {
        let ed = &self.doc.editor;
        At {
            doc: self.doc.id,
            rev: ed.buffer.revision(),
            cursor: ed.cursor_idx(),
            len: ed.buffer.len_chars(),
        }
    }

    /// Whether a suggestion could be used here at all.
    fn ghost_allowed(&self) -> bool {
        let ed = &self.doc.editor;
        // The user's own settings: a project must not turn this on.
        self.settings.ghost_text != "off"
            && matches!(self.doc.kind, DocKind::Text)
            && !ed.buffer.is_read_only()
            && ed.buffer.disk_text().is_none()
            && ed.selection().is_none()
            && ed.cursor_count() == 1
    }

    /// Follow the cursor and ask after a pause (event loop).
    pub(crate) fn update_ghost(&mut self) {
        self.poll_model();
        let now = self.ghost_at();
        if !self.ghost_allowed() {
            self.ghost = Ghost::Nothing(now);
            return;
        }
        if self.ghost.at() != Some(now) {
            self.ghost = self.moved_ghost(now);
        }
        let Ghost::Settling { at, since } = self.ghost else {
            return;
        };
        if since.elapsed() < SETTLE || self.doc.lsp.is_pending() {
            return;
        }
        if self.settings.ghost_text == "lsp" {
            let pos = self.cursor_pos();
            self.ghost = match self.ask(Want::Ghost(at), Ask::Inline(pos)) {
                true => Ghost::Asked(at),
                false => Ghost::Nothing(at),
            };
        } else if !matches!(self.model, Model::Busy { .. }) {
            self.ask_model(at);
        }
    }

    /// The text or the cursor changed: typing along the suggestion keeps the
    /// rest of it, other typing asks again.
    fn moved_ghost(&self, now: At) -> Ghost {
        let typed = self
            .ghost
            .at()
            .filter(|at| at.doc == now.doc && at.rev != now.rev);
        let Some(before) = typed else {
            return Ghost::Nothing(now);
        };
        let inserted = now.cursor.checked_sub(before.cursor);
        if let (Ghost::Shown { text, .. }, Some(n)) = (&self.ghost, inserted)
            && now.len == before.len + n
            && let Some(rest) =
                text.strip_prefix(&self.doc.editor.buffer.slice(before.cursor, now.cursor))
            && !rest.is_empty()
        {
            return Ghost::Shown {
                at: now,
                text: rest.to_owned(),
            };
        }
        Ghost::Settling {
            at: now,
            since: Instant::now(),
        }
    }

    pub(crate) fn ghost_timeout(&self) -> Option<Duration> {
        match &self.ghost {
            // Unsent edits have their own timer, a busy model wakes the loop.
            Ghost::Settling { since, .. }
                if !self.doc.lsp.is_pending() && !matches!(self.model, Model::Busy { .. }) =>
            {
                Some(SETTLE.saturating_sub(since.elapsed()))
            }
            _ => None,
        }
    }

    fn ask_model(&mut self, at: At) {
        let buf = &self.doc.editor.buffer;
        let before = buf.slice(at.cursor.saturating_sub(BEFORE), at.cursor);
        let after = buf.slice(at.cursor, (at.cursor + AFTER).min(at.len));
        let url = format!("{}/infill", self.settings.ghost_text.trim_end_matches('/'));
        let body = serde_json::json!({
            "input_prefix": before,
            "input_suffix": after,
            "n_predict": 48,
            "temperature": 0,
            "stop": ["\n"],
            "stream": false,
            "cache_prompt": true,
        });
        let (tx, rx) = mpsc::channel();
        let wake = self.wake.clone();
        std::thread::spawn(move || {
            let _ = tx.send(infill(&url, &body));
            if let Some(w) = wake {
                w();
            }
        });
        let told = match self.model {
            Model::Failed => Told::Yes,
            Model::Ready | Model::Busy { .. } => Told::No,
        };
        self.model = Model::Busy { at, told, rx };
        self.ghost = Ghost::Asked(at);
    }

    fn poll_model(&mut self) {
        let Model::Busy { at, told, rx } = &self.model else {
            return;
        };
        let (at, told) = (*at, *told);
        let reply = match rx.try_recv() {
            Err(mpsc::TryRecvError::Empty) => return,
            Ok(r) => r,
            Err(mpsc::TryRecvError::Disconnected) => Err("no answer".into()),
        };
        match reply {
            Ok(text) => {
                self.model = Model::Ready;
                self.show_ghost(at, &text);
            }
            Err(e) => {
                self.no_ghost(at);
                if told == Told::No {
                    self.doc.editor.message = Some(format!("Ghost text: {e}"));
                }
                self.model = Model::Failed;
            }
        }
    }

    pub(crate) fn no_ghost(&mut self, at: At) {
        if self.ghost == Ghost::Asked(at) {
            self.ghost = Ghost::Nothing(at);
        }
    }

    pub(crate) fn on_inline(&mut self, at: At, found: &[InlineCompletion]) {
        let buf = &self.doc.editor.buffer;
        let text = match at.rev == buf.revision() {
            true => found.iter().find_map(|c| new_text(buf, at.cursor, c)),
            false => None,
        };
        match text {
            Some(t) => self.show_ghost(at, &t),
            None => self.no_ghost(at),
        }
    }

    fn show_ghost(&mut self, at: At, text: &str) {
        if self.ghost != Ghost::Asked(at) {
            return; // typed on since
        }
        // Only what is seen is ever inserted: the rest of this line.
        let line: String = text
            .chars()
            .take_while(|c| *c == '\t' || !c.is_control())
            .collect();
        let line = line.trim_end();
        let buf = &self.doc.editor.buffer;
        let rest = buf.slice(at.cursor, (at.cursor + line.chars().count()).min(at.len));
        self.ghost = match line.is_empty() || rest == line {
            true => Ghost::Nothing(at),
            false => Ghost::Shown {
                at,
                text: line.to_owned(),
            },
        };
    }

    /// The suggestion at the cursor, while nothing else uses its keys.
    pub(crate) fn ghost_text(&self) -> Option<&str> {
        match &self.ghost {
            Ghost::Shown { at, text }
                if *at == self.ghost_at()
                    && self.ghost_allowed()
                    && self.editor_focused()
                    && matches!(self.intel.popup, Popup::Closed)
                    && matches!(self.intel.snippet, SnippetSession::Inactive) =>
            {
                Some(text)
            }
            _ => None,
        }
    }

    /// Tab takes the suggestion, Alt-Right its next word, Esc drops it.
    pub(crate) fn ghost_key(&mut self, key: &KeySpec) -> bool {
        if key.ctrl || key.shift || !self.ghost_on_screen() {
            return false;
        }
        let Some(text) = self.ghost_text().map(str::to_owned) else {
            return false;
        };
        let take = match (key.alt, key.key) {
            (false, Key::Tab) => text.as_str(),
            (true, Key::Right) => first_word(&text),
            (false, Key::Escape) => "",
            _ => return false,
        };
        if take.is_empty() {
            self.ghost = Ghost::Nothing(self.ghost_at());
            return true;
        }
        self.doc.editor.undo_mark();
        self.doc.editor.insert_text(take);
        self.after_edit_key();
        // What is left stays; after all of it, the next is asked for.
        self.ghost = self.moved_ghost(self.ghost_at());
        true
    }

    /// A wrapped row with no room left does not show it.
    fn ghost_on_screen(&self) -> bool {
        let ed = &self.doc.editor;
        let at = ed.cursor;
        let text = ed.buffer.line_text(at.line);
        ed.line_rows(at.line).iter().any(|r| {
            let x0 = match ed.wrap() {
                skink_core::Wrap::Off => 0,
                _ => crate::text::display_col(&text, r.start, ed.tab_width),
            };
            let items = self.inlines(r, &text, x0);
            items.iter().any(|i| i.is_ghost())
        })
    }
}

/// The blanks and the name, or the one sign, that `text` starts with.
fn first_word(text: &str) -> &str {
    let mut seen = false;
    let mut end = 0;
    for (i, c) in text.char_indices() {
        let goes_on = match seen {
            false => c.is_whitespace() || is_word(c) || end == i,
            true => is_word(c),
        };
        if !goes_on {
            break;
        }
        end = i + c.len_utf8();
        if !c.is_whitespace() {
            if !is_word(c) {
                break;
            }
            seen = true;
        }
    }
    &text[..end]
}

/// What an answer adds at the cursor; `None` when it would change other text.
fn new_text(buf: &skink_core::Buffer, cursor: usize, c: &InlineCompletion) -> Option<String> {
    let (start, end) = match c.range {
        Some(r) => char_range(buf, r),
        None => (cursor, cursor),
    };
    if !(start..=end).contains(&cursor) {
        return None;
    }
    let text = c.text.strip_prefix(&buf.slice(start, cursor))?;
    Some(text.strip_suffix(&buf.slice(cursor, end))?.to_owned())
}

fn infill(url: &str, body: &serde_json::Value) -> Result<String, String> {
    let raw =
        skink_host::post_json(url, body, REPLY_WITHIN, MAX_REPLY).map_err(|e| e.to_string())?;
    let v: serde_json::Value = serde_json::from_slice(&raw).map_err(|e| e.to_string())?;
    match v.get("content").and_then(|c| c.as_str()) {
        Some(s) => Ok(s.to_owned()),
        None => Err("the server's answer has no text".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use skink_lsp::{Position, Range};

    #[test]
    fn words_of_a_suggestion() {
        for (text, want) in [
            ("foo.bar()", "foo"),
            ("  foo bar", "  foo"),
            (".bar", "."),
            (" + x", " +"),
            ("()", "("),
            ("\u{e9}t\u{e9} x", "\u{e9}t\u{e9}"),
            ("   ", "   "),
            ("", ""),
        ] {
            assert_eq!(first_word(text), want, "{text:?}");
        }
    }

    #[test]
    fn answers_only_add_text_at_the_cursor() {
        // `let x|)` with the cursor at 5.
        let buf = skink_core::Buffer::from_text("let x)\n");
        let range = |a, b| Some(Range::new(Position::new(0, a), Position::new(0, b)));
        for (text, range, want) in [
            (" = 1", None, Some(" = 1")),
            ("let x = 1", range(0, 5), Some(" = 1")),
            (" = f()", range(5, 6), Some(" = f(")),
            ("let y = 1", range(0, 5), None),
            ("a", range(0, 2), None),
            ("a", range(5, 6), None),
        ] {
            let c = InlineCompletion {
                text: text.into(),
                range,
            };
            assert_eq!(new_text(&buf, 5, &c).as_deref(), want, "{text}");
        }
    }
}
