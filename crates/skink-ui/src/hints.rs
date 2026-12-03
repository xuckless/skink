//! The hint bar: one row with the most useful keys for whatever has the
//! keys now (`"hints": false` hides it). Also which keys this terminal can
//! send at all, so hints, menus and the palette do not name dead ones.

use crate::{App, Focus, Overlay, doc::DocKind, gitui::ViewWhat, preview};
use ratatui::{
    style::Style,
    text::{Line, Span},
};
use skink_config::{Key, KeySpec};
use unicode_width::UnicodeWidthStr;

/// Below this height the row is worth more than the hints.
const MIN_HEIGHT: u16 = 16;

/// How the terminal reports keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum KeyProtocol {
    /// Classic escape codes: some chords arrive as other keys.
    #[default]
    Legacy,
    /// The kitty keyboard protocol: every chord arrives.
    Kitty,
}

impl KeyProtocol {
    /// What the terminal sends instead of `k`, when it cannot send it.
    pub fn arrives_as(self, k: &KeySpec) -> Option<&'static str> {
        if self == KeyProtocol::Kitty || !k.ctrl {
            return None;
        }
        match (k.shift, k.key) {
            (true, Key::Char(_)) => Some("the same key without Shift"),
            (false, Key::Char(']')) => Some("Ctrl-5 in some terminals"),
            (false, Key::Char('/')) => Some("Ctrl-7 in some terminals"),
            (false, Key::Char('\\')) => Some("Ctrl-4 in some terminals"),
            (false, Key::Char('i')) => Some("Tab"),
            (false, Key::Char('m')) => Some("Enter"),
            (false, Key::Char('[')) => Some("Escape"),
            _ => None,
        }
    }

    /// The key never arrives (rather than only under another name).
    pub fn lost(self, k: &KeySpec) -> bool {
        self.arrives_as(k)
            .is_some_and(|w| !w.ends_with("some terminals"))
    }
}

/// A hint's key: looked up in the keymap, or fixed by the view.
enum K {
    Act(&'static str),
    Is(&'static str),
}
use K::{Act, Is};

type Hints = &'static [(K, &'static str)];

const TEXT: Hints = &[
    (Act("CommandPalette"), "commands"),
    (Act("QuickOpen"), "find file"),
    (Act("Save"), "save"),
    (Act("Find"), "find"),
    (Act("GotoDefinition"), "definition"),
    (Act("AiPrompt"), "AI"),
];
const SELECTION: Hints = &[
    (Act("Copy"), "copy"),
    (Act("Cut"), "cut"),
    (Act("SpawnMultiCursor"), "select next match"),
    (Act("ExpandSelection"), "grow selection"),
    (Act("ToggleComment"), "comment"),
    (Act("AiPrompt"), "AI edit"),
];
const START: Hints = &[
    (Is("↑ ↓"), "choose"),
    (Is("Enter"), "open"),
    (Is("type"), "new file"),
    (Act("CommandPalette"), "commands"),
];
const TREE: Hints = &[
    (Is("Enter"), "open"),
    (Is("a"), "new file"),
    (Is("r"), "rename"),
    (Is("d"), "delete"),
    (Is("/"), "filter"),
    (Is("Esc"), "back"),
];
const TERMINAL: Hints = &[
    (Act("ToggleTerminal"), "back to file"),
    (Act("NewTerminal"), "new terminal"),
    (Act("NextTab"), "next tab"),
    (Act("TerminalHistory"), "history"),
];
const MARKDOWN: Hints = &[
    (Act("TogglePreview"), "source"),
    (Is("Tab"), "next link"),
    (Is("Enter"), "open link"),
    (Act("Find"), "find"),
];
const TABLE: Hints = &[
    (Act("TogglePreview"), "source"),
    (Is("Shift-wheel"), "sideways"),
    (Act("Find"), "find"),
];
const JSON: Hints = &[
    (Is("Enter"), "open, close"),
    (Is("← →"), "close, open"),
    (Is("+ -"), "all"),
    (Act("TogglePreview"), "source"),
    (Act("Find"), "find"),
];
const ANSWER: Hints = &[
    (Act("AiPrompt"), "ask"),
    (Act("Copy"), "copy"),
    (Is("Tab"), "next link"),
    (Act("Quit"), "close"),
];
const IMAGE: Hints = &[
    (Is("+ -"), "zoom"),
    (Is("0"), "fit"),
    (Act("TogglePreview"), "source"),
    (Act("Quit"), "close"),
];
const HELP: Hints = &[
    (Is("Enter"), "open link"),
    (Is("Tab"), "next link"),
    (Is("Backspace"), "back"),
    (Is("Esc"), "close"),
];
const GIT_STATUS: Hints = &[
    (Is("s u"), "stage, unstage"),
    (Is("Enter"), "open"),
    (Is("c"), "commit"),
    (Is("d"), "discard"),
    (Is("P p"), "push, pull"),
    (Is("b"), "branches"),
];
const REVIEW: Hints = &[
    (Is("c"), "comment"),
    (Is("] ["), "next, previous comment"),
    (Is("x"), "resolve"),
    (Is("a"), "send to agent"),
    (Is("Enter"), "open file"),
];
const COMPARE: Hints = &[
    (Is("n p"), "next, previous change"),
    (Is("> <"), "copy across"),
    (Is("Enter"), "edit"),
    (Is("s"), "save both"),
];
const LOG: Hints = &[
    (Is("↑ ↓"), "commit"),
    (Is("Enter"), "open"),
    (Is("c"), "review"),
];
const BRANCHES: Hints = &[(Is("Enter"), "switch"), (Is("D"), "delete")];
const STASHES: Hints = &[(Is("Enter"), "apply"), (Is("p"), "pop"), (Is("D"), "drop")];
const JUMPS: Hints = &[(Is("Enter"), "open"), (Act("Quit"), "close")];
const DEBUGGING: Hints = &[
    (Act("DebugContinue"), "continue"),
    (Act("DebugStepOver"), "step over"),
    (Act("DebugStepInto"), "step into"),
    (Act("DebugStepOut"), "step out"),
    (Act("DebugStop"), "stop"),
    (Act("Hover"), "value"),
];
const DEBUG_PANEL: Hints = &[
    (Is("Enter"), "open, expand"),
    (Is("w"), "add watch"),
    (Is("e"), "evaluate"),
    (Is("d"), "remove"),
    (Act("DebugContinue"), "continue"),
    (Act("DebugStop"), "stop"),
];

impl App {
    fn hints(&self) -> Hints {
        if self.focus() == Focus::Tree {
            return TREE;
        }
        if self.active_is_term() {
            return TERMINAL;
        }
        match &self.doc.kind {
            DocKind::Preview(p) => match (&p.source, &p.kind) {
                (preview::Source::Help(_), _) => HELP,
                (preview::Source::Text { .. }, _) => ANSWER,
                (_, preview::PreviewKind::Markdown(_)) => MARKDOWN,
                (_, preview::PreviewKind::Table(_)) => TABLE,
                (_, preview::PreviewKind::Json(_)) => JSON,
                (_, preview::PreviewKind::Image(_)) => IMAGE,
            },
            DocKind::Git(v) => match v.what {
                ViewWhat::Status { .. } => GIT_STATUS,
                ViewWhat::Review(_) => REVIEW,
                ViewWhat::Compare(_) => COMPARE,
                ViewWhat::Log { .. } => LOG,
                ViewWhat::Branches { .. } => BRANCHES,
                ViewWhat::Stashes { .. } => STASHES,
                ViewWhat::Blame | ViewWhat::Diff => JUMPS,
            },
            DocKind::Debug(_) => DEBUG_PANEL,
            DocKind::Text if self.debug.session().is_some_and(|s| s.is_live()) => DEBUGGING,
            DocKind::Text if self.on_start_screen() => START,
            DocKind::Text if self.doc.editor.selection().is_some() => SELECTION,
            DocKind::Text => TEXT,
        }
    }

    /// Rows the hint bar takes.
    pub(crate) fn hint_rows(&self, window: u16) -> u16 {
        u16::from(
            self.settings.hints
                && window >= MIN_HEIGHT
                && matches!(
                    self.overlay,
                    Overlay::None
                        | Overlay::Prompt(_)
                        | Overlay::Picker(_)
                        | Overlay::Context(_)
                        | Overlay::Menu(_)
                ),
        )
    }

    /// The hint bar's text, cut to whole hints that fit `width`.
    pub(crate) fn hint_line(&self, width: u16) -> Line<'static> {
        let t = &self.theme;
        let mut spans = vec![Span::raw(" ")];
        let mut used = 1;
        for (k, what) in self.hints() {
            let key = match k {
                Act(a) => self.menu_key(a),
                Is(s) => (*s).to_owned(),
            };
            let w = key.width() + what.width() + 4;
            if key.is_empty() || used + w > usize::from(width) {
                continue;
            }
            used += w;
            spans.push(Span::styled(key, Style::new().fg(t.c(t.fg_dim))));
            spans.push(Span::styled(
                format!(" {what}   "),
                Style::new().fg(t.c(t.comment)),
            ));
        }
        Line::from(spans)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use skink_config::parse_key;

    #[test]
    fn legacy_terminals_lose_some_chords() {
        for (key, lost, noted) in [
            ("CtrlShift-t", true, true),
            ("Ctrl-]", false, true),
            ("Ctrl-s", false, false),
            ("CtrlShiftUp", false, false),
            ("Alt-P", false, false),
        ] {
            let k = parse_key(key).unwrap();
            let p = KeyProtocol::Legacy;
            assert_eq!(
                (p.lost(&k), p.arrives_as(&k).is_some()),
                (lost, noted),
                "{key}"
            );
            assert_eq!(KeyProtocol::Kitty.arrives_as(&k), None, "{key}");
        }
    }
}
