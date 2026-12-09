//! One place for Settings, Plugins, Keys and Themes: a row of page titles
//! over the settings screen, the plugin store, the key-binding editor and
//! the appearance settings (the theme with a live preview). A click on a
//! title, Ctrl-PageUp / Ctrl-PageDown or Alt-1..4 switch pages.

use crate::settings_screen::Section;
use crate::{App, Overlay};
use ratatui::{
    Frame,
    crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind},
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
};
use unicode_width::UnicodeWidthStr;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Page {
    Settings,
    Plugins,
    Keys,
    Themes,
}

const PAGES: [(Page, &str); 4] = [
    (Page::Settings, "Settings"),
    (Page::Plugins, "Plugins"),
    (Page::Keys, "Keys"),
    (Page::Themes, "Themes"),
];

/// The titles: (x0, x1, page) from `x`.
fn titles(x: u16) -> Vec<(u16, u16, Page)> {
    let mut at = x + 1;
    PAGES
        .iter()
        .map(|(p, name)| {
            let w = name.width() as u16 + 2;
            let r = (at, at + w, *p);
            at += w + 1;
            r
        })
        .collect()
}

impl App {
    /// The page on screen, if one is.
    pub(crate) fn page(&self) -> Option<Page> {
        match &self.overlay {
            Overlay::Settings(s) => Some(match s.section {
                Section::All => Page::Settings,
                Section::Looks => Page::Themes,
            }),
            Overlay::Packages(_) => Some(Page::Plugins),
            Overlay::Keys(_) => Some(Page::Keys),
            _ => None,
        }
    }

    pub(crate) fn open_page(&mut self, page: Page) {
        match page {
            Page::Settings => self.open_settings_screen(None),
            Page::Plugins => self.open_catalog(),
            Page::Keys => self.open_key_editor(None),
            Page::Themes => self.open_settings_section(Section::Looks, Some("colorscheme")),
        }
    }

    /// Alt-1..4 and Ctrl-PageUp / Ctrl-PageDown on a page. True when used.
    pub(crate) fn page_key(&mut self, ev: KeyEvent) -> bool {
        let Some(now) = self.page() else {
            return false;
        };
        let at = PAGES.iter().position(|(p, _)| *p == now).unwrap_or(0);
        let to = match (ev.code, ev.modifiers) {
            (KeyCode::Char(c @ '1'..='4'), KeyModifiers::ALT) => c as usize - '1' as usize,
            (KeyCode::PageDown, KeyModifiers::CONTROL) => (at + 1) % PAGES.len(),
            (KeyCode::PageUp, KeyModifiers::CONTROL) => (at + PAGES.len() - 1) % PAGES.len(),
            _ => return false,
        };
        self.open_page(PAGES[to].0);
        true
    }

    /// A click on a page title. True when used.
    pub(crate) fn page_mouse(&mut self, m: MouseEvent) -> bool {
        let strip = self.areas.pages;
        if !matches!(m.kind, MouseEventKind::Down(MouseButton::Left))
            || strip.height == 0
            || m.row != strip.y
        {
            return false;
        }
        if let Some((_, _, p)) = titles(strip.x)
            .into_iter()
            .find(|(x0, x1, _)| (*x0..*x1).contains(&m.column))
        {
            self.open_page(p);
        }
        true
    }

    /// The titles row at the top of `body`; the page goes below it.
    pub(crate) fn render_page_strip(&mut self, frame: &mut Frame, body: Rect) -> Rect {
        let t = self.theme;
        let Some(now) = self.page() else {
            self.areas.pages = Rect::default();
            return body;
        };
        let strip = Rect { height: 1, ..body };
        self.areas.pages = strip;
        let base = Style::new().bg(t.c(t.bg_dark)).fg(t.c(t.fg_dim));
        let mut spans = vec![Span::styled(" ", base)];
        for (p, name) in PAGES {
            let style = match p == now {
                true => Style::new()
                    .bg(t.c(t.blue))
                    .fg(t.c(t.bg_dark))
                    .add_modifier(Modifier::BOLD),
                false => base,
            };
            spans.push(Span::styled(format!(" {name} "), style));
            spans.push(Span::styled(" ", base));
        }
        let used: usize = spans.iter().map(|s| s.content.width()).sum();
        let hint = "Ctrl-PgUp/PgDn switch · Esc close ";
        if used + hint.width() < strip.width as usize {
            spans.push(Span::styled(
                " ".repeat(strip.width as usize - used - hint.width()),
                base,
            ));
            spans.push(Span::styled(hint, Style::new().fg(t.c(t.comment))));
        }
        frame.render_widget(Paragraph::new(Line::from(spans)).style(base), strip);
        Rect {
            y: body.y + 1,
            height: body.height.saturating_sub(1),
            ..body
        }
    }
}
