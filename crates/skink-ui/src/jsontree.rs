//! JSON (also with comments, and one value per line) as a tree whose
//! objects and arrays open and close (`:preview`).

use crate::preview::{LineKind, Rendered};
use skink_syntax::{Hl, Span};
use std::collections::HashSet;

/// Deeper nesting is an error, not a stack overflow.
const MAX_DEPTH: usize = 256;
const MAX_NODES: usize = 100_000;
/// Longer values are cut.
const MAX_VALUE: usize = 400;
/// A new tree opens as many levels as fit about this many lines.
const FIRST_LINES: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Object,
    Array,
    Leaf(Hl),
}

#[derive(Debug, Clone)]
struct Node {
    parent: Option<usize>,
    depth: usize,
    /// As written, or the place in an array.
    key: Key,
    kind: Kind,
    /// A leaf as written.
    text: String,
    /// The source line.
    line: usize,
    children: usize,
    /// The first node that is not inside this one.
    end: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Key {
    None,
    Name(String),
    Index(usize),
}

impl std::fmt::Display for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Key::None => Ok(()),
            Key::Name(n) => f.write_str(n),
            Key::Index(i) => write!(f, "{i}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Outcome {
    Whole,
    /// Too many values: the rest is not shown.
    Cut,
    Broken {
        line: usize,
        why: &'static str,
    },
}

struct Parser<'a> {
    chars: std::iter::Peekable<std::str::Chars<'a>>,
    line: usize,
    nodes: Vec<Node>,
}

/// Why reading stopped early.
enum Stop {
    Cut,
    Broken(&'static str),
}

impl Parser<'_> {
    fn next(&mut self) -> Option<char> {
        let c = self.chars.next();
        self.line += usize::from(c == Some('\n'));
        c
    }

    /// Skip blanks and comments; the next char.
    fn peek(&mut self) -> Result<Option<char>, Stop> {
        loop {
            match self.chars.peek().copied() {
                Some(c) if c.is_whitespace() || c == '\u{feff}' => {
                    self.next();
                }
                Some('/') => {
                    self.next();
                    match self.next() {
                        Some('/') => while self.next().is_some_and(|c| c != '\n') {},
                        Some('*') => {
                            let mut last = ' ';
                            loop {
                                match self.next() {
                                    Some('/') if last == '*' => break,
                                    Some(c) => last = c,
                                    None => return Err(Stop::Broken("a comment is not closed")),
                                }
                            }
                        }
                        _ => return Err(Stop::Broken("unexpected /")),
                    }
                }
                c => return Ok(c),
            }
        }
    }

    /// A quoted string (with its quotes) or a bare word.
    fn token(&mut self) -> Result<String, Stop> {
        let mut out = String::new();
        match self.chars.peek().copied() {
            Some(q @ ('"' | '\'')) => {
                out.extend(self.next());
                loop {
                    match self.chars.peek().copied() {
                        None | Some('\n') => return Err(Stop::Broken("a string is not closed")),
                        Some('\\') => {
                            out.extend(self.next());
                            out.extend(self.next());
                        }
                        Some(c) => {
                            out.extend(self.next());
                            if c == q {
                                return Ok(out);
                            }
                        }
                    }
                }
            }
            _ => {
                while let Some(c) = self.chars.peek().copied()
                    && !c.is_whitespace()
                    && !"{}[],:\"'/".contains(c)
                {
                    out.extend(self.next());
                }
                match out.is_empty() {
                    true => Err(Stop::Broken("a value is missing")),
                    false => Ok(out),
                }
            }
        }
    }

    fn value(&mut self, parent: Option<usize>, depth: usize, key: Key) -> Result<(), Stop> {
        let first = self.peek()?;
        if self.nodes.len() >= MAX_NODES {
            return Err(Stop::Cut);
        }
        if depth > MAX_DEPTH {
            return Err(Stop::Broken("nested too deeply"));
        }
        let me = self.nodes.len();
        let (kind, close) = match first {
            Some('{') => (Kind::Object, '}'),
            Some('[') => (Kind::Array, ']'),
            None => return Err(Stop::Broken("the file ends too early")),
            Some(_) => (Kind::Leaf(Hl::Constant), ' '),
        };
        self.nodes.push(Node {
            parent,
            depth,
            key,
            kind,
            text: String::new(),
            line: self.line,
            children: 0,
            end: me + 1,
        });
        if let Some(p) = parent {
            self.nodes[p].children += 1;
        }
        if let Kind::Leaf(_) = kind {
            let text = self.token()?;
            let number = |t: &str| t.starts_with(|c: char| c.is_ascii_digit() || "+-.".contains(c));
            let hl = match text.as_str() {
                "true" | "false" => Hl::Boolean,
                t if t.starts_with(['"', '\'']) => Hl::String,
                t if number(t) => Hl::Number,
                "null" | "NaN" | "Infinity" => Hl::Constant,
                _ => {
                    self.nodes.pop();
                    if let Some(p) = parent {
                        self.nodes[p].children -= 1;
                    }
                    return Err(Stop::Broken("this is not a value"));
                }
            };
            self.nodes[me].kind = Kind::Leaf(hl);
            self.nodes[me].text = text;
            return Ok(());
        }
        self.next();
        loop {
            let c = self.peek()?;
            if c == Some(close) {
                self.next();
                break;
            }
            let key = match kind {
                Kind::Object => {
                    let name = match c {
                        None => return Err(Stop::Broken("a bracket is not closed")),
                        Some(_) => self.token()?,
                    };
                    if self.peek()? != Some(':') {
                        return Err(Stop::Broken("a : is missing"));
                    }
                    self.next();
                    Key::Name(unquoted(&name).to_owned())
                }
                Kind::Array | Kind::Leaf(_) => Key::Index(self.nodes[me].children),
            };
            self.value(Some(me), depth + 1, key)?;
            match self.peek()? {
                // A comma after the last one is fine.
                Some(',') => {
                    self.next();
                }
                Some(c) if c == close => {}
                None => return Err(Stop::Broken("a bracket is not closed")),
                Some(_) => return Err(Stop::Broken("a , is missing")),
            }
        }
        self.nodes[me].end = self.nodes.len();
        Ok(())
    }
}

fn unquoted(s: &str) -> &str {
    let inner = s.strip_prefix(['"', '\'']).unwrap_or(s);
    inner.strip_suffix(['"', '\'']).unwrap_or(inner)
}

fn parse(text: &str) -> (Vec<Node>, Outcome) {
    let mut p = Parser {
        chars: text.chars().peekable(),
        line: 0,
        nodes: Vec::new(),
    };
    let mut values = 0;
    let stop = loop {
        match p.peek() {
            Err(stop) => break Some(stop),
            Ok(None) if values == 0 => break Some(Stop::Broken("the file is empty")),
            Ok(None) => break None,
            Ok(Some(_)) => {}
        }
        // One value, or one per line.
        if let Err(stop) = p.value(None, 0, Key::None) {
            break Some(stop);
        }
        values += 1;
    };
    let total = p.nodes.len();
    // Where reading stopped, what was open ends there.
    for i in (0..total).rev() {
        if let Some(parent) = p.nodes[i].parent {
            p.nodes[parent].end = p.nodes[parent].end.max(p.nodes[i].end);
        }
    }
    let roots: Vec<usize> = (0..total)
        .filter(|i| p.nodes[*i].parent.is_none())
        .collect();
    if roots.len() > 1 {
        for (n, i) in roots.into_iter().enumerate() {
            p.nodes[i].key = Key::Index(n);
        }
    }
    let outcome = match stop {
        None => Outcome::Whole,
        Some(Stop::Cut) => Outcome::Cut,
        Some(Stop::Broken(why)) => Outcome::Broken { line: p.line, why },
    };
    (p.nodes, outcome)
}

/// A change of what is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Act {
    /// At the node of a line of the page.
    Toggle(usize),
    Open(usize),
    /// Close it, or go to what it is in.
    Close(usize),
    OpenAll,
    CloseAll,
}

/// How a tree opens, but for what was opened and closed by hand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Levels {
    /// Not read yet: as many as fit.
    Fit,
    Open(usize),
}

pub struct JsonTree {
    nodes: Vec<Node>,
    outcome: Outcome,
    levels: Levels,
    /// Nodes that are the other way than `levels` says.
    flipped: HashSet<usize>,
    /// The node on each line of the page (a note has none).
    rows: Vec<usize>,
    pub page: Rendered,
}

impl JsonTree {
    pub fn new() -> Self {
        Self {
            nodes: Vec::new(),
            outcome: Outcome::Whole,
            levels: Levels::Fit,
            flipped: HashSet::new(),
            rows: Vec::new(),
            page: Rendered::default(),
        }
    }

    /// Read `text`; what is open stays open, by name.
    pub fn read(&mut self, text: &str) {
        let flipped: HashSet<String> = self.flipped.iter().map(|&i| self.path(i)).collect();
        (self.nodes, self.outcome) = parse(text);
        self.flipped = match flipped.is_empty() {
            true => HashSet::new(),
            false => (0..self.nodes.len())
                .filter(|&i| self.nodes[i].children > 0 && flipped.contains(&self.path(i)))
                .collect(),
        };
        if self.levels == Levels::Fit && !self.nodes.is_empty() {
            let mut counts = vec![0; MAX_DEPTH + 2];
            for n in &self.nodes {
                counts[n.depth] += 1;
            }
            let mut lines = 0;
            let fits = |n: &&usize| {
                lines += **n;
                lines <= FIRST_LINES
            };
            let levels = counts.iter().take_while(fits).count();
            self.levels = Levels::Open(levels.saturating_sub(1).max(1));
        }
        self.lay_out();
    }

    fn path(&self, mut i: usize) -> String {
        let mut out = self.nodes[i].key.to_string();
        while let Some(p) = self.nodes[i].parent {
            out = format!("{}\0{out}", self.nodes[p].key);
            i = p;
        }
        out
    }

    fn is_open(&self, i: usize) -> bool {
        let by_level = match self.levels {
            Levels::Fit => true,
            Levels::Open(n) => self.nodes[i].depth < n,
        };
        self.nodes[i].children > 0 && by_level != self.flipped.contains(&i)
    }

    /// Change what is open; the line for the cursor.
    pub fn act(&mut self, act: Act) -> usize {
        let here = match act {
            Act::Toggle(l) | Act::Open(l) | Act::Close(l) => l,
            Act::OpenAll | Act::CloseAll => 0,
        };
        let Some(&i) = self.rows.get(here) else {
            return here;
        };
        let open = self.is_open(i);
        let mut at = i;
        match (act, open) {
            (Act::Toggle(_), _) | (Act::Open(_), false) | (Act::Close(_), true) => {
                if self.nodes[i].children > 0 && !self.flipped.remove(&i) {
                    self.flipped.insert(i);
                }
            }
            (Act::Close(_), false) => at = self.nodes[i].parent.unwrap_or(i),
            (Act::Open(_), true) => {}
            (Act::OpenAll | Act::CloseAll, _) => {
                self.flipped.clear();
                let all = act == Act::OpenAll;
                self.levels = Levels::Open(if all { usize::MAX } else { 1 });
            }
        }
        self.lay_out();
        self.rows.partition_point(|r| *r < at)
    }

    /// Whether char `col` of `line` is the arrow or name of something that
    /// opens.
    pub fn opens_at(&self, line: usize, col: usize) -> bool {
        self.rows.get(line).is_some_and(|&i| {
            let n = &self.nodes[i];
            n.children > 0 && col < n.depth * 2 + 2 + n.key.to_string().chars().count()
        })
    }

    fn lay_out(&mut self) {
        let mut page = Rendered::default();
        let mut lines = Vec::new();
        self.rows.clear();
        if let Outcome::Broken { line, why } = &self.outcome {
            // First, so it is seen; the tree below is what came before it.
            lines.push(format!("Line {}: {why}", line + 1));
            page.spans.push(vec![Span {
                start: 0,
                end: lines[0].chars().count(),
                hl: Hl::Error,
            }]);
            // It stands for the first node.
            self.rows.push(0);
        }
        if self.nodes.is_empty() {
            self.rows.clear();
        }
        let mut i = 0;
        while i < self.nodes.len() {
            let n = &self.nodes[i];
            let open = self.is_open(i);
            let mut line = "  ".repeat(n.depth);
            let mut spans = Vec::new();
            let mut push = |s: &str, hl: Hl| {
                let start = line.chars().count();
                line.push_str(s);
                spans.push(Span {
                    start,
                    end: start + s.chars().count(),
                    hl,
                });
            };
            let arrow = match (n.children > 0, open) {
                (false, _) => "  ",
                (true, true) => "\u{25be} ",
                (true, false) => "\u{25b8} ",
            };
            push(arrow, Hl::Comment);
            let (key, hl) = (n.key.to_string(), &n.key);
            match hl {
                Key::None => {}
                Key::Name(_) => push(&key, Hl::Property),
                Key::Index(_) => push(&key, Hl::Comment),
            }
            if n.key != Key::None {
                push(": ", Hl::Punctuation);
            }
            let count = |one: &str, many: &str| match n.children {
                0 => String::new(),
                1 => format!("1 {one}"),
                c => format!("{c} {many}"),
            };
            match n.kind {
                Kind::Object => push(&format!("{{{}}}", count("key", "keys")), Hl::Comment),
                Kind::Array => push(&format!("[{}]", count("item", "items")), Hl::Comment),
                Kind::Leaf(hl) => match n.text.char_indices().nth(MAX_VALUE) {
                    Some((b, _)) => push(&format!("{}\u{2026}", &n.text[..b]), hl),
                    None => push(&n.text, hl),
                },
            }
            // A source line shows as the first thing on it.
            if page.line_map.last().is_none_or(|m| m.0 != n.line) {
                page.line_map.push((n.line, lines.len()));
            }
            lines.push(line);
            page.spans.push(spans);
            self.rows.push(i);
            i = if open { i + 1 } else { n.end };
        }
        if self.outcome == Outcome::Cut {
            let note = format!("Only the first {MAX_NODES} values are shown");
            page.spans.push(vec![Span {
                start: 0,
                end: note.chars().count(),
                hl: Hl::Comment,
            }]);
            lines.push(note);
        }
        page.kinds = vec![LineKind::Text; lines.len()];
        page.text = lines.join("\n");
        self.page = page;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(text: &str) -> JsonTree {
        let mut t = JsonTree::new();
        t.read(text);
        t
    }

    fn lines(t: &JsonTree) -> Vec<&str> {
        t.page.text.split('\n').collect()
    }

    const DOC: &str = r#"{
  "name": "skink", // a comment
  "tags": ["a", {"deep": null}],
  "empty": {}, 'n': -1.5e3, bare: true,
}"#;

    #[test]
    fn opens_and_closes() {
        let mut t = tree(DOC);
        let all = [
            "\u{25be} {5 keys}",
            "    name: \"skink\"",
            "  \u{25be} tags: [2 items]",
            "      0: \"a\"",
            "    \u{25be} 1: {1 key}",
            "        deep: null",
            "    empty: {}",
            "    n: -1.5e3",
            "    bare: true",
        ];
        assert_eq!(lines(&t), all);
        assert_eq!(t.page.preview_line(2), 2, "source line to page line");
        // (act, cursor line after, lines after)
        for (act, at, n) in [
            (Act::Toggle(2), 2, 6),
            (Act::Close(2), 0, 6),
            (Act::Open(2), 2, 9),
            (Act::Open(2), 2, 9),
            (Act::Close(5), 4, 9),
            (Act::Close(4), 4, 8),
            (Act::Toggle(1), 1, 8),
            (Act::CloseAll, 0, 6),
            (Act::OpenAll, 0, 9),
            (Act::Close(0), 0, 1),
            (Act::Toggle(99), 99, 1),
        ] {
            assert_eq!(t.act(act), at, "{act:?}");
            assert_eq!(lines(&t).len(), n, "{act:?}");
        }
        t.act(Act::OpenAll);
        assert!(t.opens_at(2, 2) && t.opens_at(2, 7));
        assert!(!t.opens_at(2, 9) && !t.opens_at(1, 0) && !t.opens_at(6, 0));
    }

    #[test]
    fn what_is_closed_stays_closed_when_the_file_changes() {
        let mut t = tree(DOC);
        t.act(Act::Close(2));
        t.read(&DOC.replace("\"name\"", "\"new\": 1, \"name\""));
        assert_eq!(lines(&t)[3], "  \u{25b8} tags: [2 items]");
    }

    #[test]
    fn broken_files_say_where_and_show_what_came_before() {
        for (text, note, kept) in [
            ("", "Line 1: the file is empty", 0),
            ("{\"a\": 1,\n\"b\" 2}", "Line 2: a : is missing", 2),
            ("[1,\n2", "Line 2: a bracket is not closed", 3),
            ("[1 2]", "Line 1: a , is missing", 2),
            ("{\"a\": \"x\n\"}", "Line 1: a string is not closed", 2),
            ("[oops]", "Line 1: this is not a value", 1),
            ("[1] /* ", "Line 1: a comment is not closed", 2),
            ("}", "Line 1: a value is missing", 1),
            ("{\"a\":", "Line 1: the file ends too early", 1),
        ] {
            let t = tree(text);
            assert_eq!(lines(&t)[0], note, "{text}");
            assert_eq!(t.nodes.len(), kept, "{text}");
        }
        let deep = tree(&"[".repeat(100_000));
        assert_eq!(lines(&deep)[0], "Line 1: nested too deeply");
    }

    #[test]
    fn big_files_start_closed_and_are_cut() {
        let rows: Vec<String> = (0..300).map(|i| format!("{{\"id\": {i}}}")).collect();
        let t = tree(&format!("[{}]", rows.join(",")));
        assert_eq!(lines(&t).len(), 301, "the rows, each closed");
        // One value per line.
        let t = tree("{\"a\": 1}\n{\"a\": 2}\n");
        assert_eq!(lines(&t)[2], "\u{25be} 1: {1 key}");
        let t = tree(&format!("[{}]", "1,".repeat(MAX_NODES + 5)));
        assert!(t.page.text.ends_with("values are shown"));
    }
}
