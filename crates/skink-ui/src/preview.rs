//! Live previews of the active file in a tab of their own: rendered Markdown
//! (headings, emphasis, lists, task lists, quotes, tables, rules, links,
//! syntax-coloured code fences and local images), CSV tables, JSON trees and
//! image files.
//!
//! A preview is a read-only document whose text is the rendered output; its
//! colours come from the renderer instead of tree-sitter. Lines that hold an
//! image are blank in that text; the view draws it there.

use pulldown_cmark::{
    BlockQuoteKind, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd,
};
use skink_syntax::{Hl, Span};
use std::path::PathBuf;
use unicode_width::UnicodeWidthStr;

/// What a preview tab shows, and whether it is up to date.
pub struct Preview {
    pub source: Source,
    pub kind: PreviewKind,
    pub state: RenderState,
}

/// Where a preview's text comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// A file (canonical path), live from its tab while one is open.
    File(PathBuf),
    /// The help pages (`:help`).
    Help(crate::help::HelpNav),
    /// Text in memory (an AI answer, the agent panel).
    Text { md: String, then: Follow },
}

/// Where the cursor goes when the text changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Follow {
    Keep,
    End,
}

pub enum PreviewKind {
    Markdown(Rendered),
    /// CSV and TSV.
    Table(Rendered),
    Json(JsonTree),
    Image(ImageView),
}

/// Whether the rendered output matches the source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenderState {
    /// Needs rendering (new, source edited, or resized).
    Stale,
    /// Rendered from `rev` of the source at `width` columns.
    Fresh { rev: SourceRev, width: u16 },
}

/// Which version of its source a preview shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceRev {
    /// Help and text in memory: whoever changes it marks it stale.
    Memory,
    /// The source is open in a tab: that buffer's revision.
    Buffer(u64),
    /// The source is only on disk.
    Disk(skink_core::DiskStamp),
}

/// Rendered Markdown: the text, colour spans per line, links and where each
/// source block landed (for scroll-sync).
#[derive(Debug, Default, Clone)]
pub struct Rendered {
    pub text: String,
    pub spans: Vec<Vec<Span>>,
    /// What each line is (code panels get a background of their own).
    pub kinds: Vec<LineKind>,
    pub links: Vec<LinkSpan>,
    /// (source line, preview line) per block, in order.
    pub line_map: Vec<(usize, usize)>,
    /// Headings drawn larger, over their line and the next.
    pub big: Vec<(usize, Scale)>,
    pub pictures: Vec<Spot>,
}

/// How much larger a heading is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scale {
    Double,
    OneAndHalf,
}

impl Scale {
    /// Cells for text `w` cells wide.
    pub fn cells(self, w: usize) -> usize {
        match self {
            Scale::Double => w * 2,
            // Groups of four characters in three double cells.
            Scale::OneAndHalf => w / 4 * 6 + (w % 4 * 3).div_ceil(4) * 2,
        }
    }
}

/// A picture's place: its first line, the column it starts at, its cells.
#[derive(Debug, Clone)]
pub struct Spot {
    pub line: usize,
    pub col: usize,
    pub cols: u16,
    pub rows: u16,
    pub path: PathBuf,
    pub loaded: crate::picture::Loaded,
}

/// What the place a preview is drawn on can show.
#[derive(Clone, Copy)]
pub struct Look<'a> {
    pub width: u16,
    /// Larger headings.
    pub big: bool,
    /// Local pictures, for a file in this folder.
    pub pictures: Option<Room<'a>>,
}

#[derive(Clone, Copy)]
pub struct Room<'a> {
    pub base: &'a std::path::Path,
    /// A cell in pixels.
    pub cell: (u16, u16),
    pub max_rows: u16,
    pub files: &'a std::cell::RefCell<crate::picture::Files>,
}

/// What a rendered line is part of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LineKind {
    #[default]
    Text,
    /// A line of a code panel; the panel starts at char column `from`
    /// (after quote bars and list indentation).
    Code { from: usize },
    /// A line a picture is drawn on.
    Picture,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkSpan {
    pub line: usize,
    pub start: usize,
    pub end: usize,
    pub url: String,
}

impl Rendered {
    /// Preview line showing source line `src` (the block at or before it).
    pub fn preview_line(&self, src: usize) -> usize {
        self.line_map
            .iter()
            .take_while(|(s, _)| *s <= src)
            .last()
            .map_or(0, |(_, p)| *p)
    }

    /// The link under (line, char column), if any.
    pub fn link_at(&self, line: usize, col: usize) -> Option<&str> {
        self.links
            .iter()
            .find(|l| l.line == line && (l.start..l.end).contains(&col))
            .map(|l| l.url.as_str())
    }
}

/// One output line being built.
#[derive(Default)]
struct OutLine {
    text: String,
    len: usize,
    spans: Vec<Span>,
    kind: LineKind,
}

impl OutLine {
    fn push(&mut self, s: &str, hl: Option<Hl>) {
        let n = s.chars().count();
        if let Some(hl) = hl
            && n > 0
        {
            self.spans.push(Span {
                start: self.len,
                end: self.len + n,
                hl,
            });
        }
        self.text.push_str(s);
        self.len += n;
    }

    /// Only container prefixes (quote bars, indentation) on it.
    fn is_blank(&self) -> bool {
        self.kind == LineKind::Text
            && self
                .text
                .trim_matches(|c: char| c == '▎' || c.is_whitespace())
                .is_empty()
    }
}

/// A styled stretch of inline text.
#[derive(Clone)]
struct Run {
    text: String,
    hl: Option<Hl>,
    url: Option<String>,
}

/// A block quote: plain, or one of GitHub's alerts (`> [!NOTE]`).
#[derive(Clone, Copy)]
enum QuoteKind {
    Plain,
    Alert(BlockQuoteKind),
}

impl QuoteKind {
    fn bar(self) -> Hl {
        match self {
            QuoteKind::Plain => Hl::Bullet,
            QuoteKind::Alert(k) => alert_hl(k),
        }
    }
}

fn alert_hl(k: BlockQuoteKind) -> Hl {
    match k {
        BlockQuoteKind::Note => Hl::Note,
        BlockQuoteKind::Tip => Hl::Tip,
        BlockQuoteKind::Important => Hl::Important,
        BlockQuoteKind::Warning => Hl::Warning,
        BlockQuoteKind::Caution => Hl::Caution,
    }
}

fn alert_title(k: BlockQuoteKind) -> &'static str {
    match k {
        BlockQuoteKind::Note => "ℹ Note",
        BlockQuoteKind::Tip => "★ Tip",
        BlockQuoteKind::Important => "‼ Important",
        BlockQuoteKind::Warning => "▲ Warning",
        BlockQuoteKind::Caution => "✖ Caution",
    }
}

#[derive(Clone)]
enum ListKind {
    /// `depth` among bullet lists picks the glyph (• ◦ ▪).
    Bullet { depth: usize },
    /// Numbers right-aligned to the widest one in the list.
    Ordered { next: u64, digits: usize },
}

/// An item's marker: still to print on its first line, or printed (the
/// following lines indent by its width).
#[derive(Clone)]
enum Marker {
    Pending { text: String, hl: Hl },
    Printed(usize),
}

/// Container context: block quotes and list items add a prefix per line.
#[derive(Clone)]
enum Frame {
    Quote(QuoteKind),
    List(ListKind),
    Item(Marker),
}

/// Inside an image that is drawn: its alt text is not needed.
enum Pending {
    None,
    Picture(PathBuf, crate::picture::Loaded),
}

struct Renderer<'a> {
    look: Look<'a>,
    image: Pending,
    big: Vec<(usize, Scale)>,
    pictures: Vec<Spot>,
    width: usize,
    out: Vec<OutLine>,
    links: Vec<LinkSpan>,
    line_map: Vec<(usize, usize)>,
    frames: Vec<Frame>,
    runs: Vec<Run>,
    /// Inline style stack (emphasis, strong, links, headings).
    styles: Vec<Hl>,
    link: Option<String>,
    code: Option<(String, String)>,
    table: Option<Table>,
    line_starts: Vec<usize>,
    /// Item counts of the ordered lists, in document order (for aligning
    /// their numbers).
    ordered: std::collections::VecDeque<u64>,
}

#[derive(Default)]
struct Table {
    rows: Vec<Vec<String>>,
    cell: String,
    head_rows: usize,
}

const OPTIONS: Options = Options::ENABLE_TABLES
    .union(Options::ENABLE_TASKLISTS)
    .union(Options::ENABLE_STRIKETHROUGH)
    .union(Options::ENABLE_FOOTNOTES)
    .union(Options::ENABLE_GFM)
    .union(Options::ENABLE_YAML_STYLE_METADATA_BLOCKS);

/// Item counts of every ordered list, in the order the lists start.
fn ordered_counts(src: &str) -> std::collections::VecDeque<u64> {
    let mut out = Vec::new();
    // Per open list: its slot in `out` when ordered.
    let mut open: Vec<Option<usize>> = Vec::new();
    for ev in Parser::new_ext(src, OPTIONS) {
        match ev {
            Event::Start(Tag::List(first)) => {
                open.push(first.map(|_| {
                    out.push(0);
                    out.len() - 1
                }));
            }
            Event::End(TagEnd::List(_)) => {
                open.pop();
            }
            Event::Start(Tag::Item) => {
                if let Some(Some(i)) = open.last() {
                    out[*i] += 1;
                }
            }
            _ => {}
        }
    }
    out.into()
}

/// Render Markdown `src` for a view `width` columns wide (at most 100: a
/// comfortable reading width).
pub fn render_markdown(src: &str, width: u16) -> Rendered {
    render(
        src,
        Look {
            width,
            big: false,
            pictures: None,
        },
    )
}

/// [`render_markdown`] for a place that may show more than text.
pub fn render(src: &str, look: Look) -> Rendered {
    let width = (look.width as usize).clamp(20, 100);
    let mut line_starts = vec![0];
    line_starts.extend(src.match_indices('\n').map(|(i, _)| i + 1));
    let mut r = Renderer {
        width,
        out: Vec::new(),
        links: Vec::new(),
        line_map: Vec::new(),
        frames: Vec::new(),
        runs: Vec::new(),
        styles: Vec::new(),
        link: None,
        code: None,
        table: None,
        look,
        image: Pending::None,
        big: Vec::new(),
        pictures: Vec::new(),
        line_starts,
        ordered: ordered_counts(src),
    };
    for (ev, range) in Parser::new_ext(src, OPTIONS).into_offset_iter() {
        r.event(ev, range.start);
    }
    r.flush();
    while r.out.last().is_some_and(OutLine::is_blank) {
        r.out.pop();
    }
    let mut text = String::new();
    let mut spans = Vec::with_capacity(r.out.len());
    let mut kinds = Vec::with_capacity(r.out.len());
    for (i, l) in r.out.into_iter().enumerate() {
        if i > 0 {
            text.push('\n');
        }
        match l.kind {
            // Code panels keep their padding: it carries the background.
            LineKind::Code { .. } => text.push_str(&l.text),
            LineKind::Text | LineKind::Picture => text.push_str(l.text.trim_end()),
        }
        spans.push(l.spans);
        kinds.push(l.kind);
    }
    Rendered {
        text,
        spans,
        kinds,
        links: r.links,
        line_map: r.line_map,
        big: r.big,
        pictures: r.pictures,
    }
}

/// Render `md` for a popup: no wider than its own lines need.
pub fn render_popup(md: &str, max: usize) -> Rendered {
    let natural = md.lines().map(|l| l.chars().count()).max().unwrap_or(0);
    render_markdown(md, (natural + 4).min(max) as u16)
}

/// Split `s` into lines of at most `w` chars, at spaces where it can.
fn wrap_words(s: &str, w: usize) -> Vec<String> {
    let w = w.max(1);
    let mut out = Vec::new();
    let mut line = String::new();
    for word in s.split_whitespace() {
        let mut word: Vec<char> = word.chars().collect();
        loop {
            let used = line.chars().count();
            let gap = usize::from(used > 0);
            if used + gap + word.len() <= w {
                if gap == 1 {
                    line.push(' ');
                }
                line.extend(word.iter());
                break;
            }
            if used > 0 {
                out.push(std::mem::take(&mut line));
                continue;
            }
            // A word longer than the line: break it.
            let rest = word.split_off(w);
            out.push(word.into_iter().collect());
            word = rest;
        }
    }
    if !line.is_empty() || out.is_empty() {
        out.push(line);
    }
    out
}

impl Renderer<'_> {
    /// The local picture `url` names, when pictures are shown here.
    fn local_picture(&self, url: &str) -> Pending {
        let Some(room) = self.look.pictures.filter(|_| self.table.is_none()) else {
            return Pending::None;
        };
        let name = url
            .split(['#', '?'])
            .next()
            .unwrap_or(url)
            .replace("%20", " ");
        if name.contains("://") || name.is_empty() {
            return Pending::None;
        }
        let path = room.base.join(name);
        match room.files.borrow_mut().load(&path) {
            Some(l) => Pending::Picture(path, l),
            None => Pending::None,
        }
    }

    /// Leave room for a picture.
    fn put_picture(&mut self, path: PathBuf, loaded: crate::picture::Loaded) {
        let Some(room) = self.look.pictures else {
            return;
        };
        self.flush();
        let mut probe = OutLine::default();
        self.prefix(true, &mut probe);
        let col = probe.len;
        let max = (self.width.saturating_sub(col).max(1) as u16, room.max_rows);
        let (cols, rows) = crate::picture::fit_inline(loaded.size, room.cell, max);
        let line = self.out.len();
        for r in 0..rows {
            let mut l = std::mem::take(&mut probe);
            if r > 0 {
                self.prefix(false, &mut l);
            }
            l.kind = LineKind::Picture;
            self.out.push(l);
        }
        self.pictures.push(Spot {
            line,
            col,
            cols,
            rows,
            path,
            loaded,
        });
    }

    fn src_line(&self, byte: usize) -> usize {
        self.line_starts.partition_point(|&s| s <= byte) - 1
    }

    fn style(&self) -> Option<Hl> {
        self.styles.last().copied()
    }

    /// The per-line prefix from quotes and lists; `first` prints item markers.
    fn prefix(&mut self, first: bool, out: &mut OutLine) {
        for f in &mut self.frames {
            match f {
                Frame::Quote(k) => out.push("▎ ", Some(k.bar())),
                Frame::List(_) => {}
                Frame::Item(m) => match m {
                    Marker::Pending { text, hl } if first => {
                        let n = text.chars().count();
                        out.push(text, Some(*hl));
                        *m = Marker::Printed(n);
                    }
                    Marker::Pending { text, .. } => {
                        out.push(&" ".repeat(text.chars().count()), None);
                    }
                    Marker::Printed(n) => out.push(&" ".repeat(*n), None),
                },
            }
        }
    }

    fn blank(&mut self) {
        if self.out.last().is_some_and(|l| !l.is_blank()) {
            let mut l = OutLine::default();
            for f in &self.frames {
                if let Frame::Quote(k) = f {
                    l.push("▎", Some(k.bar()));
                }
            }
            self.out.push(l);
        }
    }

    /// Word-wrap the pending inline runs into lines.
    fn flush(&mut self) {
        if self.runs.is_empty() {
            return;
        }
        let runs = std::mem::take(&mut self.runs);
        let mut line = OutLine::default();
        self.prefix(true, &mut line);
        let indent = line.len;
        let mut at_start = true;
        for run in runs {
            // Split into words, keeping single spaces as separators.
            for (wi, word) in run.text.split(' ').enumerate() {
                if wi > 0 && !at_start {
                    if line.len + 1 > self.width {
                        self.out.push(std::mem::take(&mut line));
                        self.prefix(false, &mut line);
                        at_start = true;
                    } else {
                        line.push(" ", run.hl);
                    }
                }
                if word.is_empty() {
                    continue;
                }
                let w = word.chars().count();
                if !at_start && line.len + w > self.width && line.len > indent {
                    // The separator space stays behind on the old line.
                    if line.text.ends_with(' ') {
                        line.text.pop();
                        line.len -= 1;
                        for s in &mut line.spans {
                            s.end = s.end.min(line.len);
                        }
                        line.spans.retain(|s| s.start < s.end);
                    }
                    self.out.push(std::mem::take(&mut line));
                    self.prefix(false, &mut line);
                }
                let start = line.len;
                line.push(word, run.hl);
                if let Some(url) = &run.url {
                    self.links.push(LinkSpan {
                        line: self.out.len(),
                        start,
                        end: line.len,
                        url: url.clone(),
                    });
                }
                at_start = false;
            }
        }
        self.out.push(line);
    }

    fn text(&mut self, s: &str) {
        if matches!(self.image, Pending::Picture(..)) {
            return;
        }
        if let Some((_, buf)) = &mut self.code {
            buf.push_str(s);
            return;
        }
        if let Some(t) = &mut self.table {
            t.cell.push_str(s);
            return;
        }
        self.runs.push(Run {
            text: s.replace('\n', " "),
            hl: self.style(),
            url: self.link.clone(),
        });
    }

    fn event(&mut self, ev: Event, at: usize) {
        match ev {
            Event::Start(tag) => self.start(tag, at),
            Event::End(tag) => self.end(tag),
            Event::Text(t) => self.text(&t),
            Event::Code(t) => {
                if let Some(tb) = &mut self.table {
                    tb.cell.push_str(&t);
                } else {
                    // No-break spaces pad the tint without becoming a
                    // place to wrap.
                    self.runs.push(Run {
                        text: format!("\u{a0}{t}\u{a0}"),
                        hl: Some(match self.style() {
                            Some(Hl::Link) => Hl::Link,
                            _ => Hl::Code,
                        }),
                        url: self.link.clone(),
                    });
                }
            }
            Event::SoftBreak => self.text(" "),
            Event::HardBreak => self.flush(),
            Event::Rule => {
                self.flush();
                self.blank();
                let mut l = OutLine::default();
                self.prefix(true, &mut l);
                let w = self.width.saturating_sub(l.len);
                l.push(&"─".repeat(w), Some(Hl::Rule));
                self.out.push(l);
                self.blank();
            }
            Event::TaskListMarker(done) => {
                // The box takes the bullet's place.
                if let Some(Frame::Item(m @ Marker::Pending { .. })) = self.frames.last_mut() {
                    *m = Marker::Pending {
                        text: if done { "☑ " } else { "☐ " }.into(),
                        hl: if done { Hl::Tip } else { Hl::Bullet },
                    };
                }
            }
            Event::Html(h) | Event::InlineHtml(h) => {
                let h = h.trim();
                let src = h
                    .contains("<img")
                    .then(|| h.split("src=\"").nth(1)?.split('"').next())
                    .flatten();
                if let Some(src) = src
                    && let Pending::Picture(path, l) = self.local_picture(src)
                {
                    self.put_picture(path, l);
                    return;
                }
                // Comments are invisible on GitHub too.
                if !(h.starts_with("<!--") || h.is_empty()) {
                    self.runs.push(Run {
                        text: h.replace('\n', " "),
                        hl: Some(Hl::Comment),
                        url: None,
                    });
                }
            }
            Event::FootnoteReference(f) => self.runs.push(Run {
                text: format!("[{f}]"),
                hl: Some(Hl::Link),
                url: None,
            }),
            _ => {}
        }
    }

    fn start(&mut self, tag: Tag, at: usize) {
        let src = self.src_line(at);
        match tag {
            Tag::Paragraph => {
                if self.frames.is_empty() {
                    self.line_map.push((src, self.out.len()));
                }
            }
            Tag::Heading { level, .. } => {
                self.flush();
                self.blank();
                self.line_map.push((src, self.out.len()));
                self.styles.push(match level {
                    HeadingLevel::H1 | HeadingLevel::H2 => Hl::Heading,
                    HeadingLevel::H3 => Hl::Subheading,
                    HeadingLevel::H4 => Hl::MinorHeading,
                    HeadingLevel::H5 | HeadingLevel::H6 => Hl::FaintHeading,
                });
            }
            Tag::BlockQuote(kind) => {
                self.flush();
                self.blank();
                self.line_map.push((src, self.out.len()));
                let kind = kind.map_or(QuoteKind::Plain, QuoteKind::Alert);
                self.frames.push(Frame::Quote(kind));
                match kind {
                    QuoteKind::Plain => self.styles.push(Hl::Quote),
                    QuoteKind::Alert(k) => {
                        self.runs.push(Run {
                            text: alert_title(k).into(),
                            hl: Some(alert_hl(k)),
                            url: None,
                        });
                        self.flush();
                    }
                }
            }
            Tag::CodeBlock(kind) => {
                self.flush();
                self.line_map.push((src, self.out.len()));
                let lang = match kind {
                    CodeBlockKind::Fenced(l) => l.split([' ', ',']).next().unwrap_or("").to_owned(),
                    CodeBlockKind::Indented => String::new(),
                };
                self.code = Some((lang, String::new()));
            }
            Tag::List(first) => {
                self.flush();
                if self.frames.is_empty() {
                    self.line_map.push((src, self.out.len()));
                }
                let kind = match first {
                    Some(n) => {
                        let count = self.ordered.pop_front().unwrap_or(1).max(1);
                        let last = n.saturating_add(count - 1);
                        ListKind::Ordered {
                            next: n,
                            digits: last.to_string().len(),
                        }
                    }
                    None => ListKind::Bullet {
                        depth: self
                            .frames
                            .iter()
                            .filter(|f| matches!(f, Frame::List(ListKind::Bullet { .. })))
                            .count(),
                    },
                };
                self.frames.push(Frame::List(kind));
            }
            Tag::Item => {
                self.flush();
                let text = match self.frames.iter_mut().rev().find_map(|f| match f {
                    Frame::List(k) => Some(k),
                    _ => None,
                }) {
                    Some(ListKind::Ordered { next, digits }) => {
                        let m = format!("{:>w$}. ", *next, w = *digits);
                        *next += 1;
                        m
                    }
                    Some(ListKind::Bullet { depth }) => {
                        format!("{} ", ["•", "◦", "▪"][*depth % 3])
                    }
                    None => "• ".to_owned(),
                };
                self.frames.push(Frame::Item(Marker::Pending {
                    text,
                    hl: Hl::Bullet,
                }));
            }
            Tag::Emphasis => self.styles.push(Hl::Emphasis),
            Tag::Strong => self.styles.push(Hl::Strong),
            Tag::Strikethrough => self.styles.push(Hl::Strike),
            Tag::Link { dest_url, .. } => {
                self.link = Some(dest_url.to_string());
                self.styles.push(Hl::Link);
            }
            Tag::Image { dest_url, .. } => {
                self.image = self.local_picture(&dest_url);
                self.styles.push(Hl::Comment);
                if matches!(self.image, Pending::Picture(..)) {
                    return;
                }
                // Not shown here: a placeholder with the alt text.
                self.runs.push(Run {
                    text: "🖼 ".into(),
                    hl: Some(Hl::Comment),
                    url: None,
                });
            }
            Tag::FootnoteDefinition(label) => {
                self.flush();
                self.blank();
                self.runs.push(Run {
                    text: format!("[{label}]"),
                    hl: Some(Hl::Link),
                    url: None,
                });
                self.runs.push(Run {
                    text: " ".into(),
                    hl: None,
                    url: None,
                });
            }
            Tag::Table(_) => {
                self.flush();
                self.line_map.push((src, self.out.len()));
                self.table = Some(Table::default());
            }
            Tag::TableHead | Tag::TableRow => {
                if let Some(t) = &mut self.table {
                    t.rows.push(Vec::new());
                }
            }
            Tag::TableCell => {
                if let Some(t) = &mut self.table {
                    t.cell.clear();
                }
            }
            Tag::MetadataBlock(_) => self.code = Some(("yaml".into(), String::new())),
            _ => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph => {
                self.flush();
                if !self.in_tight_item() {
                    self.blank();
                }
            }
            TagEnd::Heading(level) => {
                self.styles.pop();
                let at = self.out.len();
                self.flush();
                let scale = match level {
                    HeadingLevel::H1 => Some(Scale::Double),
                    HeadingLevel::H2 => Some(Scale::OneAndHalf),
                    _ => None,
                };
                // A heading on one line that still fits when larger.
                if let Some(scale) = scale
                    && self.look.big
                    && self.frames.is_empty()
                    && self.out.len() == at + 1
                    && scale.cells(self.out[at].text.width()) <= self.width
                {
                    self.big.push((at, scale));
                    self.out.push(OutLine::default());
                }
                let rule = match level {
                    HeadingLevel::H1 => Some(("━", Hl::Heading)),
                    HeadingLevel::H2 => Some(("─", Hl::Rule)),
                    _ => None,
                };
                if let Some((ch, hl)) = rule {
                    let mut l = OutLine::default();
                    self.prefix(false, &mut l);
                    let w = self.width.saturating_sub(l.len);
                    l.push(&ch.repeat(w), Some(hl));
                    self.out.push(l);
                }
                self.blank();
            }
            TagEnd::BlockQuote(_) => {
                self.flush();
                if let Some(Frame::Quote(QuoteKind::Plain)) = self.frames.pop() {
                    self.styles.pop();
                }
                // The quote's own trailing bar line becomes a plain blank one.
                if self.out.last().is_some_and(OutLine::is_blank) {
                    self.out.pop();
                }
                self.blank();
            }
            TagEnd::CodeBlock | TagEnd::MetadataBlock(_) => {
                if let Some((lang, body)) = self.code.take() {
                    self.code_block(&lang, &body);
                }
                self.blank();
            }
            TagEnd::List(_) => {
                self.flush();
                self.frames.pop();
                if !self.frames.iter().any(|f| matches!(f, Frame::Item(_))) {
                    self.blank();
                }
            }
            TagEnd::Item => {
                self.flush();
                self.frames.pop();
            }
            TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough => {
                self.styles.pop();
            }
            TagEnd::Link => {
                self.styles.pop();
                self.link = None;
            }
            TagEnd::Image => {
                self.styles.pop();
                if let Pending::Picture(path, l) = std::mem::replace(&mut self.image, Pending::None)
                {
                    self.put_picture(path, l);
                }
            }
            TagEnd::FootnoteDefinition => {
                self.flush();
            }
            TagEnd::TableCell => {
                if let Some(t) = &mut self.table {
                    let cell = std::mem::take(&mut t.cell);
                    if let Some(row) = t.rows.last_mut() {
                        row.push(cell.trim().to_owned());
                    }
                }
            }
            TagEnd::TableHead => {
                if let Some(t) = &mut self.table {
                    t.head_rows = t.rows.len();
                }
            }
            TagEnd::Table => {
                if let Some(t) = self.table.take() {
                    self.table(t);
                }
                self.blank();
            }
            _ => {}
        }
    }

    /// Items of a tight list hold their text directly; no blank between them.
    fn in_tight_item(&self) -> bool {
        matches!(self.frames.last(), Some(Frame::Item(_)))
    }

    /// A tinted panel: a top row with the language on the right, the code
    /// indented by two, and a bottom padding row.
    fn code_block(&mut self, lang: &str, body: &str) {
        let body = body.strip_suffix('\n').unwrap_or(body);
        let spans: Vec<Vec<Span>> = skink_syntax::Lang::from_name(lang)
            .map(|l| {
                let mut h = skink_syntax::Highlighter::new_inline(l);
                h.update(body);
                h.highlights(body, 0, body.lines().count().max(1))
            })
            .unwrap_or_default();
        let mut probe = OutLine::default();
        self.prefix(false, &mut probe);
        let from = probe.len;
        let avail = self.width.saturating_sub(from).max(1);
        let widest = body
            .split('\n')
            .map(|t| t.replace('\t', "    ").chars().count())
            .max()
            .unwrap_or(0);
        let label = lang.chars().count();
        let panel = (widest + 4).max(label + 4).max(24).min(avail);
        let mut lines: Vec<OutLine> = Vec::new();
        let mut top = OutLine::default();
        if label + 1 < panel {
            top.push(&" ".repeat(panel - label - 1), None);
            top.push(lang, Some(Hl::Comment));
        }
        lines.push(top);
        for (i, text) in body.split('\n').enumerate() {
            let mut l = OutLine::default();
            l.push("  ", None);
            l.push(&text.replace('\t', "    "), None);
            if !text.contains('\t') {
                l.spans
                    .extend(spans.get(i).into_iter().flatten().map(|s| Span {
                        start: s.start + 2,
                        end: s.end + 2,
                        hl: s.hl,
                    }));
            }
            lines.push(l);
        }
        lines.push(OutLine::default());
        for body in lines {
            let mut l = OutLine::default();
            self.prefix(false, &mut l);
            l.kind = LineKind::Code { from };
            let off = l.len;
            l.text.push_str(&body.text);
            l.spans.extend(body.spans.into_iter().map(|s| Span {
                start: s.start + off,
                end: s.end + off,
                hl: s.hl,
            }));
            l.len += body.len;
            let pad = (from + panel).saturating_sub(l.len);
            l.push(&" ".repeat(pad), None);
            self.out.push(l);
        }
    }

    fn table(&mut self, t: Table) {
        let cols = t.rows.iter().map(Vec::len).max().unwrap_or(0);
        if cols == 0 {
            return;
        }
        let mut widths = vec![1; cols];
        for row in &t.rows {
            for (i, c) in row.iter().enumerate() {
                widths[i] = widths[i].max(c.chars().count());
            }
        }
        let mut probe = OutLine::default();
        self.prefix(false, &mut probe);
        let avail = self.width.saturating_sub(probe.len);
        // Squeeze the widest columns until the table fits; cells wrap.
        let frame = 3 * cols + 1;
        while widths.iter().sum::<usize>() + frame > avail {
            let (i, w) = widths
                .iter()
                .copied()
                .enumerate()
                .max_by_key(|(_, w)| *w)
                .expect("cols > 0");
            if w <= 6 {
                break;
            }
            widths[i] = w - 1;
        }
        let rule = |l: &str, m: &str, r: &str| {
            let mut s = String::from(l);
            for (i, w) in widths.iter().enumerate() {
                s.push_str(&"─".repeat(w + 2));
                s.push_str(if i + 1 == cols { r } else { m });
            }
            s
        };
        let push_rule = |me: &mut Self, s: String| {
            let mut l = OutLine::default();
            me.prefix(false, &mut l);
            l.push(&s, Some(Hl::Rule));
            me.out.push(l);
        };
        push_rule(self, rule("╭", "┬", "╮"));
        for (ri, row) in t.rows.iter().enumerate() {
            let cells: Vec<Vec<String>> = widths
                .iter()
                .enumerate()
                .map(|(i, w)| wrap_words(row.get(i).map_or("", String::as_str), *w))
                .collect();
            let height = cells.iter().map(Vec::len).max().unwrap_or(1);
            let hl = (ri < t.head_rows).then_some(Hl::Strong);
            for k in 0..height {
                let mut l = OutLine::default();
                self.prefix(false, &mut l);
                l.push("│", Some(Hl::Rule));
                for (i, w) in widths.iter().enumerate() {
                    let shown = cells[i].get(k).map_or("", String::as_str);
                    let pad = w.saturating_sub(shown.chars().count());
                    l.push(" ", None);
                    l.push(shown, hl);
                    l.push(&" ".repeat(pad + 1), None);
                    l.push("│", Some(Hl::Rule));
                }
                self.out.push(l);
            }
            if ri + 1 == t.head_rows {
                push_rule(self, rule("├", "┼", "┤"));
            }
        }
        push_rule(self, rule("╰", "┴", "╯"));
    }
}

/// An image tab.
#[derive(Debug, Clone)]
pub struct ImageView {
    /// 1.0 fits the view; +/- zoom in steps.
    pub zoom: f32,
    pub image: Image,
}

#[derive(Debug, Clone)]
pub enum Image {
    /// Not read yet.
    None,
    Read {
        data: std::sync::Arc<Vec<u8>>,
        hash: u64,
        size: (u32, u32),
    },
    Failed(String),
}

impl ImageView {
    pub fn new() -> Self {
        ImageView {
            zoom: 1.0,
            image: Image::None,
        }
    }
}

/// What can be previewed, by file extension.
fn kind_for(path: &std::path::Path) -> Option<PreviewKind> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "md" | "markdown" | "mkd" => Some(PreviewKind::Markdown(Rendered::default())),
        "csv" | "tsv" => Some(PreviewKind::Table(Rendered::default())),
        "json" | "jsonc" | "json5" | "jsonl" | "ndjson" | "geojson" => {
            Some(PreviewKind::Json(JsonTree::new()))
        }
        "svg" | "png" | "jpg" | "jpeg" | "webp" => Some(PreviewKind::Image(ImageView::new())),
        _ => None,
    }
}

use crate::jsontree::{Act, JsonTree};
use crate::{App, doc::DocKind};

/// Larger files are not laid out as a table or tree.
const MAX_TEXT: u64 = 32 << 20;

impl App {
    /// `:preview`: open (or select) the live preview of the current Markdown
    /// or SVG file; from a preview, go back to its source.
    pub(crate) fn toggle_preview(&mut self) {
        if let DocKind::Preview(p) = &self.doc.kind {
            let Source::File(src) = p.source.clone() else {
                self.doc.editor.message = Some("This tab has no source file".into());
                return;
            };
            if crate::picture::is_raster(&src) {
                self.doc.editor.message = Some("This image has no text to show".into());
                return;
            }
            match self.find_doc(|d| d.canon.as_ref() == Some(&src)) {
                Some(i) => self.switch_to(i),
                None => self.open_path(&src),
            }
            return;
        }
        let Some(src) = self.doc.canon.clone() else {
            self.doc.editor.message =
                Some("Preview needs a Markdown, CSV, JSON or image file".into());
            return;
        };
        self.open_preview(src);
    }

    /// Open (or select) the preview of `src`.
    pub(crate) fn open_preview(&mut self, src: PathBuf) {
        let Some(kind) = kind_for(&src) else {
            self.doc.editor.message =
                Some("Preview works for Markdown, CSV, JSON and images".into());
            return;
        };
        let existing = self.find_doc(
            |d| matches!(&d.kind, DocKind::Preview(p) if p.source == Source::File(src.clone())),
        );
        if let Some(i) = existing {
            return self.switch_to(i);
        }
        // Scroll-sync starts from the source's cursor line.
        let src_line = match self.doc.canon.as_ref() == Some(&src) {
            true => self.doc.editor.cursor.line,
            false => 0,
        };
        let name = src
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        let title = format!("Preview: {name}");
        let idx = self.add_doc(
            skink_core::Editor::new(skink_core::Buffer::view(&title, "")),
            false,
        );
        if let Some(d) = self.doc_at_mut(idx) {
            d.kind = DocKind::Preview(Box::new(Preview {
                source: Source::File(src),
                kind,
                state: RenderState::Stale,
            }));
            d.syntax = None;
        }
        self.preview_sync = PreviewSync::ToSourceLine(src_line);
    }

    /// Re-render the active preview when its source changed or the view was
    /// resized. Called before each frame; cheap when nothing changed.
    pub(crate) fn refresh_preview(&mut self, width: u16, height: u16) {
        let DocKind::Preview(p) = &self.doc.kind else {
            return;
        };
        if let PreviewKind::Table(_) = p.kind
            && self.doc.editor.scroll == self.doc.editor.cursor.line
        {
            // The column names cover the top row: not the cursor's.
            let ed = &mut self.doc.editor;
            ed.scroll = ed.scroll.saturating_sub(1);
        }
        let DocKind::Preview(p) = &self.doc.kind else {
            return;
        };
        let (rev, doc) = match &p.source {
            Source::Help(_) | Source::Text { .. } => (SourceRev::Memory, None),
            // The source text: the open tab (live edits), else the file on disk.
            Source::File(src) => match self
                .find_doc(|d| d.canon.as_ref() == Some(src))
                .and_then(|i| self.doc_at(i))
            {
                Some(d) => (SourceRev::Buffer(d.editor.buffer.revision()), Some(d)),
                // Gone (a tool replacing the file): keep the last rendering.
                None => match skink_core::DiskStamp::of(src) {
                    Some(stamp) => (SourceRev::Disk(stamp), None),
                    None => return,
                },
            },
        };
        let pictures_changed = match &p.kind {
            PreviewKind::Markdown(r) => r
                .pictures
                .iter()
                .any(|s| skink_core::DiskStamp::of(&s.path) != Some(s.loaded.stamp)),
            PreviewKind::Table(_) | PreviewKind::Json(_) | PreviewKind::Image(_) => false,
        };
        let fresh = match p.state {
            RenderState::Stale => false,
            RenderState::Fresh { rev: r, width: w } => {
                // Only Markdown is laid out for the width.
                r == rev && (w == width || !matches!(p.kind, PreviewKind::Markdown(_)))
            }
        };
        if fresh && !pictures_changed {
            return;
        }
        let big = self.caps.big;
        let pictures = self.graphics() != crate::picture::Graphics::Off;
        let (cell, files) = (self.cell_px, &self.pictures.files);
        let base = match &p.source {
            Source::File(f) => f.parent().map(std::path::Path::to_path_buf),
            Source::Help(_) | Source::Text { .. } => None,
        };
        let too_large = doc.is_some_and(|d| d.editor.buffer.len_bytes() as u64 > MAX_TEXT);
        if too_large && matches!(p.kind, PreviewKind::Table(_) | PreviewKind::Json(_)) {
            let title = self.doc.editor.buffer.title().unwrap_or_default();
            self.doc
                .replace_view(&title, "The file is too large to preview");
            if let DocKind::Preview(p) = &mut self.doc.kind {
                p.state = RenderState::Fresh { rev, width };
            }
            return;
        }
        let data = match (&p.source, doc) {
            (Source::Help(nav), _) => self.help_source(nav).into_bytes(),
            (Source::Text { md, .. }, _) => md.clone().into_bytes(),
            (Source::File(_), Some(d)) => d.editor.buffer.text().into_bytes(),
            (Source::File(src), None) => match crate::picture::read(src) {
                Ok(b) => b,
                Err(_) => return,
            },
        };
        let title = self.doc.editor.buffer.title().unwrap_or_default();
        let DocKind::Preview(p) = &mut self.doc.kind else {
            return;
        };
        let follow = match p.source {
            Source::Text { then, .. } => then,
            Source::Help(_) | Source::File(_) => Follow::Keep,
        };
        let prose = matches!(p.kind, PreviewKind::Markdown(_));
        let page = match &mut p.kind {
            PreviewKind::Markdown(r) => {
                let look = Look {
                    width: width.saturating_sub(4),
                    big,
                    pictures: base.as_deref().filter(|_| pictures).map(|base| Room {
                        base,
                        cell,
                        max_rows: height.saturating_sub(2).max(4),
                        files,
                    }),
                };
                *r = render(&String::from_utf8_lossy(&data), look);
                Some(&*r)
            }
            PreviewKind::Table(r) => {
                let tabs = matches!(&p.source, Source::File(f) if f.extension().is_some_and(|e| e.eq_ignore_ascii_case("tsv")));
                *r = crate::table::render(&String::from_utf8_lossy(&data), tabs);
                Some(&*r)
            }
            PreviewKind::Json(tree) => {
                tree.read(&String::from_utf8_lossy(&data));
                Some(&tree.page)
            }
            PreviewKind::Image(img) => {
                img.image = match crate::picture::size(&data) {
                    Ok(size) => Image::Read {
                        size,
                        hash: crate::picture::hash(&data),
                        data: std::sync::Arc::new(data),
                    },
                    Err(e) => Image::Failed(e),
                };
                None
            }
        };
        if let Some(r) = page {
            let (line, scroll) = (self.doc.editor.cursor.line, self.doc.editor.scroll);
            let rendered = r.text.clone();
            let target = match self.preview_sync {
                PreviewSync::ToSourceLine(l) => Some(r.preview_line(l)),
                PreviewSync::Done => None,
            };
            self.doc.replace_view(&title, &rendered);
            let ed = &mut self.doc.editor;
            ed.set_viewport_height(height as usize);
            match target {
                Some(t) => {
                    ed.goto(Some(t + 1), Some(1));
                    // Prose starts at its heading; rows need those above.
                    ed.scroll = if prose {
                        t
                    } else {
                        t.saturating_sub(height as usize / 2)
                    };
                }
                None if follow == Follow::End => ed.move_file_end(false),
                None => {
                    ed.goto(Some(line + 1), Some(1));
                    ed.scroll = scroll;
                }
            }
        }
        if let DocKind::Preview(p) = &mut self.doc.kind {
            p.state = RenderState::Fresh { rev, width };
        }
        self.preview_sync = PreviewSync::Done;
    }

    /// Show Markdown in a read-only tab `title`, rendered.
    pub(crate) fn open_markdown_view(&mut self, title: &str, md: &str, then: Follow) {
        self.open_view(title, md);
        self.doc.kind = DocKind::Preview(Box::new(Preview {
            source: Source::Text {
                md: md.to_owned(),
                then,
            },
            kind: PreviewKind::Markdown(Rendered::default()),
            state: RenderState::Stale,
        }));
        self.doc.syntax = None;
    }

    /// Whether a pane on screen previews a file (it follows the disk, so the
    /// loop must look at it even without input).
    pub(crate) fn file_preview_on_screen(&self) -> bool {
        self.panes.panes().iter().any(|pane| {
            self.doc_at(pane.tab).is_some_and(
                |d| matches!(&d.kind, DocKind::Preview(p) if matches!(p.source, Source::File(_))),
            )
        })
    }

    /// The page of the active tab, if it is a preview made of text.
    pub(crate) fn rendered_preview(&self) -> Option<&Rendered> {
        match &self.doc.kind {
            DocKind::Preview(p) => match &p.kind {
                PreviewKind::Markdown(r) | PreviewKind::Table(r) => Some(r),
                PreviewKind::Json(tree) => Some(&tree.page),
                PreviewKind::Image(_) => None,
            },
            DocKind::Text | DocKind::Git(_) | DocKind::Debug(_) => None,
        }
    }

    /// The active tab's image, if it is an image preview.
    pub(crate) fn image_preview(&self) -> Option<&ImageView> {
        match &self.doc.kind {
            DocKind::Preview(p) => match &p.kind {
                PreviewKind::Image(img) => Some(img),
                PreviewKind::Markdown(_) | PreviewKind::Table(_) | PreviewKind::Json(_) => None,
            },
            DocKind::Text | DocKind::Git(_) | DocKind::Debug(_) => None,
        }
    }

    /// Keys a preview handles itself: Enter follows the link under the
    /// cursor and Tab / Shift-Tab move between links (Markdown); `+` / `-`
    /// / `0` zoom an image; Enter, Space, the arrows, `+` and `-` open and
    /// close parts of a JSON tree. In help, Backspace / Alt-Left go back and Esc
    /// closes the tab. True when consumed.
    pub(crate) fn preview_key(&mut self, key: &skink_config::KeySpec) -> bool {
        use skink_config::Key;
        let DocKind::Preview(p) = &mut self.doc.kind else {
            return false;
        };
        let help = matches!(p.source, Source::Help(_));
        let plain = !key.ctrl && !key.alt;
        if help && ((plain && key.key == Key::Backspace) || (key.alt && key.key == Key::Left)) {
            if !self.help_back() {
                self.doc.editor.message = Some("This is the first help page".into());
            }
            return true;
        }
        if help && plain && key.key == Key::Escape {
            if self.doc_count() > 1 {
                self.close_tab(self.active);
            } else {
                self.doc.editor.message = Some("Ctrl-Q quits".into());
            }
            return true;
        }
        if !plain {
            return false;
        }
        match (&mut p.kind, key.key) {
            (PreviewKind::Markdown(r), Key::Enter) => {
                let (line, col) = (self.doc.editor.cursor.line, self.doc.editor.cursor.col);
                let Some(url) = r.link_at(line, col).map(str::to_owned) else {
                    return false;
                };
                match &p.source {
                    Source::Help(_) if !url.contains("://") => match crate::help::topic(&url) {
                        Some(t) => self.help_go(crate::help::HelpPage::Topic(t.id)),
                        None => self.doc.editor.message = Some(format!("No help page {url}")),
                    },
                    Source::Help(_) | Source::Text { .. } => self.open_link(&url, None),
                    Source::File(f) => {
                        let base = f.parent().map(std::path::Path::to_path_buf);
                        self.open_link(&url, base.as_deref());
                    }
                }
                true
            }
            (PreviewKind::Markdown(r), Key::Tab) => {
                let ed = &self.doc.editor;
                let here = (ed.cursor.line, ed.cursor.col);
                let back = key.shift;
                let target = if back {
                    r.links.iter().rev().find(|l| (l.line, l.start) < here)
                } else {
                    r.links.iter().find(|l| (l.line, l.start) > here)
                };
                match target.map(|l| (l.line, l.start)) {
                    Some((line, col)) => self.doc.editor.goto(Some(line + 1), Some(col + 1)),
                    None => self.doc.editor.message = Some("No more links".into()),
                }
                true
            }
            (PreviewKind::Json(_), k) => {
                let line = self.doc.editor.cursor.line;
                let act = match k {
                    _ if key.shift && k != Key::Char('+') => return false,
                    Key::Enter | Key::Char(' ') => Act::Toggle(line),
                    Key::Right => Act::Open(line),
                    Key::Left => Act::Close(line),
                    Key::Char('+' | '=') => Act::OpenAll,
                    Key::Char('-') => Act::CloseAll,
                    _ => return false,
                };
                self.json_act(act);
                true
            }
            (PreviewKind::Image(img), Key::Char(c @ ('+' | '=' | '-' | '0'))) => {
                img.zoom = match c {
                    '0' => 1.0,
                    '-' => (img.zoom / 1.25).max(0.1),
                    _ => (img.zoom * 1.25).min(16.0),
                };
                true
            }
            _ => false,
        }
    }

    /// A click at (line, char column) of a JSON tree; true when it opened
    /// or closed something.
    pub(crate) fn json_click(&mut self, line: usize, col: usize) -> bool {
        match &self.doc.kind {
            DocKind::Preview(p) => match &p.kind {
                PreviewKind::Json(tree) if tree.opens_at(line, col) => {
                    self.json_act(Act::Toggle(line));
                    true
                }
                _ => false,
            },
            DocKind::Text | DocKind::Git(_) | DocKind::Debug(_) => false,
        }
    }

    fn json_act(&mut self, act: Act) {
        let DocKind::Preview(p) = &mut self.doc.kind else {
            return;
        };
        let PreviewKind::Json(tree) = &mut p.kind else {
            return;
        };
        let line = tree.act(act);
        let text = tree.page.text.clone();
        let title = self.doc.editor.buffer.title().unwrap_or_default();
        let (scroll, height) = (self.doc.editor.scroll, self.doc.editor.viewport_height);
        self.doc.replace_view(&title, &text);
        let ed = &mut self.doc.editor;
        ed.set_viewport_height(height);
        ed.scroll = scroll.min(ed.buffer.len_lines() - 1);
        ed.goto(Some(line + 1), Some(1));
    }

    /// Open a link: web links in the system browser, relative paths as files.
    pub(crate) fn open_link(&mut self, url: &str, base: Option<&std::path::Path>) {
        let is_web = url.contains("://") || url.starts_with("mailto:");
        if !is_web {
            let path = url.split('#').next().unwrap_or(url);
            if path.is_empty() {
                return;
            }
            let p = base.map_or_else(|| PathBuf::from(path), |b| b.join(path));
            return self.open_path(&p);
        }
        let Some(url) = crate::screen::safe_url(url) else {
            self.doc.editor.message = Some("That link cannot be opened".into());
            return;
        };
        let (cmd, args): (&str, Vec<&str>) = if cfg!(target_os = "macos") {
            ("open", vec![url])
        } else if cfg!(windows) {
            // Not `cmd /C start`: there `&` in a link would run a command.
            ("rundll32", vec!["url.dll,FileProtocolHandler", url])
        } else {
            ("xdg-open", vec![url])
        };
        let spawned = std::process::Command::new(cmd)
            .args(args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
        self.doc.editor.message = Some(match spawned {
            Ok(_) => format!("Opened {url}"),
            Err(e) => format!("Could not open {url}: {e}"),
        });
    }
}

/// Where a newly opened preview should scroll on its first render.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PreviewSync {
    #[default]
    Done,
    /// Show the block holding this source line.
    ToSourceLine(usize),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(r: &Rendered) -> Vec<&str> {
        r.text.split('\n').collect()
    }

    #[test]
    fn headings_lists_tasks_quotes_rules() {
        let r = render_markdown(
            "# Title\n\nSome *em* and **strong** text.\n\n- one\n- [x] done\n\n1. a\n2. b\n\n> quoted\n\n---\n",
            60,
        );
        let l = lines(&r);
        assert_eq!(l[0], "Title");
        assert_eq!(l[1].chars().count(), 60, "the H1 rule spans the page");
        assert!(l[1].starts_with("━━━"));
        assert!(l.contains(&"• one"), "{l:?}");
        assert!(l.contains(&"☑ done"), "the box replaces the bullet: {l:?}");
        assert!(l.contains(&"2. b"), "{l:?}");
        assert!(l.contains(&"▎ quoted"), "{l:?}");
        assert!(l.iter().any(|s| s.starts_with("────")));
        // Emphasis is styled, not marked up.
        let i = l.iter().position(|s| s.starts_with("Some em")).unwrap();
        assert!(r.spans[i].iter().any(|s| s.hl == Hl::Emphasis));
        assert!(r.spans[0].iter().any(|s| s.hl == Hl::Heading));
    }

    #[test]
    fn small_headings_show_no_hashes_and_differ_by_style() {
        let r = render_markdown("### Three\n\n#### Four\n\n##### Five\n\n###### Six\n", 60);
        let l = lines(&r);
        assert!(!r.text.contains('#'), "{l:?}");
        let style = |text: &str| {
            let i = l.iter().position(|s| *s == text).unwrap();
            r.spans[i][0].hl
        };
        assert_eq!(style("Three"), Hl::Subheading);
        assert_eq!(style("Four"), Hl::MinorHeading);
        assert_eq!(style("Five"), Hl::FaintHeading);
        assert_eq!(style("Six"), Hl::FaintHeading);
    }

    #[test]
    fn alerts_get_a_titled_coloured_bar() {
        let r = render_markdown(
            "> [!WARNING]\n> Mind the gap.\n\n> [!TIP]\n> Use Tab.\n",
            60,
        );
        let l = lines(&r);
        assert_eq!(l[0], "▎ ▲ Warning");
        assert_eq!(l[1], "▎ Mind the gap.");
        assert!(r.spans[0].iter().all(|s| s.hl == Hl::Warning));
        assert!(r.spans[1].iter().any(|s| s.hl == Hl::Warning), "the bar");
        let tip = l.iter().position(|s| s.contains("Tip")).unwrap();
        assert!(r.spans[tip].iter().all(|s| s.hl == Hl::Tip));
    }

    #[test]
    fn lists_nest_and_numbers_align() {
        let mut src = String::from("- a\n  - b\n    - c\n\n");
        for i in 1..=10 {
            src.push_str(&format!("{i}. item\n"));
        }
        let r = render_markdown(&src, 60);
        let l = lines(&r);
        assert!(
            l.contains(&"• a") && l.contains(&"  ◦ b") && l.contains(&"    ▪ c"),
            "{l:?}"
        );
        assert!(l.contains(&" 9. item") && l.contains(&"10. item"), "{l:?}");
        let r = render_markdown("1. a long item that wraps onto a second line here\n", 24);
        let l = lines(&r);
        assert!(
            l[1].starts_with("   "),
            "continuation under the text: {l:?}"
        );
    }

    #[test]
    fn code_is_a_tinted_panel_with_its_language() {
        let r = render_markdown("Use `x` here.\n\n```rust\nfn main() {}\n```\n", 60);
        let l = lines(&r);
        assert!(l[0].contains("\u{a0}x\u{a0}"));
        assert!(r.spans[0].iter().any(|s| s.hl == Hl::Code));
        let top = l
            .iter()
            .position(|s| s.trim_end().ends_with("rust"))
            .unwrap();
        assert!(matches!(r.kinds[top], LineKind::Code { from: 0 }));
        let code = top + 1;
        assert_eq!(l[code].trim(), "fn main() {}");
        assert_eq!(
            l[code].chars().count(),
            l[top].chars().count(),
            "padded panel"
        );
        assert!(
            matches!(r.kinds[code + 1], LineKind::Code { .. }),
            "bottom padding"
        );
        assert_eq!(r.kinds[0], LineKind::Text);
    }

    #[test]
    fn code_fences_are_highlighted_and_links_recorded() {
        let r = render_markdown(
            "See [the docs](https://example.com) now.\n\n```rust\nfn main() {}\n```\n",
            60,
        );
        let l = lines(&r);
        let code = l.iter().position(|s| s.trim() == "fn main() {}").unwrap();
        assert!(r.spans[code].iter().any(|s| s.hl == Hl::Keyword));
        let link = &r.links[0];
        assert_eq!(link.url, "https://example.com");
        assert_eq!(
            r.link_at(link.line, link.start),
            Some("https://example.com")
        );
        assert_eq!(&l[link.line][link.start..link.end], "the");
    }

    #[test]
    fn tables_get_box_borders_and_paragraphs_wrap() {
        let r = render_markdown("| a | bb |\n|---|---|\n| 1 | 2 |\n\n", 60);
        let l = lines(&r);
        assert_eq!(l[0], "╭───┬────╮");
        assert_eq!(l[1], "│ a │ bb │");
        assert_eq!(l[2], "├───┼────┤");
        // Long cells wrap instead of being cut.
        let cell = "lorem ipsum dolor sit amet ".repeat(4);
        let r = render_markdown(&format!("| k | v |\n|---|---|\n| x | {cell} |\n"), 40);
        assert!(r.text.contains("amet") && !r.text.contains('…'));
        assert!(
            r.text.lines().all(|s| s.chars().count() <= 40),
            "{}",
            r.text
        );
        let long = "word ".repeat(40);
        let r = render_markdown(&long, 30);
        assert!(r.text.lines().all(|s| s.chars().count() <= 30));
        assert!(r.text.lines().count() > 3);
    }

    #[test]
    fn scroll_sync_maps_source_lines_to_blocks() {
        let r = render_markdown("# A\n\npara\n\n# B\n\nmore\n", 40);
        let b = r.preview_line(4);
        assert_eq!(lines(&r)[b], "B");
        assert_eq!(r.preview_line(0), 0);
    }
}
