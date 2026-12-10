//! Calls and parameter lists across grammars, for changing a signature:
//! the call a name is the callee of (its arguments), and the parameter
//! list of the function a name defines or declares. Recognised by node
//! kinds and fields the grammars share (`arguments`, `parameters`,
//! `function`, `declarator`).

use crate::Lang;
use tree_sitter::Node;

/// Kinds of call nodes.
const CALLS: &[&str] = &[
    "call_expression",
    "call",
    "method_invocation",
    "invocation_expression",
    "method_call_expression",
];

/// Callee kinds that are `object.method`: the object is the receiver.
const MEMBER: &[&str] = &[
    "field_expression",
    "member_expression",
    "attribute",
    "selector_expression",
    "member_access_expression",
    "navigation_expression",
];

/// One argument of a call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Arg {
    /// Bytes of its source.
    pub span: (usize, usize),
    /// `name=value` (Python, ...): the name.
    pub keyword: Option<String>,
    /// `*a`, `...a`, `**k`: it stands for any number.
    pub spread: bool,
}

/// A call, as found from its callee's name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallSite {
    /// Bytes of the argument list, parentheses included.
    pub list: (usize, usize),
    pub args: Vec<Arg>,
    /// `object.method(...)`: the object is the receiver parameter.
    pub member: bool,
}

/// One parameter of a definition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Param {
    pub span: (usize, usize),
    pub name: String,
    /// `self`, `&mut self` (Rust), `self` / `cls` first in Python: given
    /// by `object.method(...)` calls, not in their arguments.
    pub receiver: bool,
}

/// A definition's or declaration's parameter list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Params {
    /// Bytes of the list, parentheses included.
    pub list: (usize, usize),
    pub params: Vec<Param>,
}

/// What the name at a byte is part of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NameUse {
    /// The callee of a call.
    Call(CallSite),
    /// The name of a function definition or declaration.
    Defines(Params),
    /// In an import (`use`, `import`): nothing to change for a signature.
    Imported,
    /// Anything else (a function passed as a value).
    Other,
}

/// What the name at `byte` is part of.
pub fn name_use(lang: Lang, src: &str, byte: usize) -> NameUse {
    let Some(tree) = lang.parser().and_then(|mut p| p.parse(src, None)) else {
        return NameUse::Other;
    };
    let Some(name) = tree.root_node().descendant_for_byte_range(byte, byte + 1) else {
        return NameUse::Other;
    };
    if let Some(call) = in_tokens(name, src) {
        return NameUse::Call(call);
    }
    if imported(name) {
        return NameUse::Imported;
    }
    let mut n = name;
    // Walk up while the name is still the callee or the defined name.
    for _ in 0..6 {
        let Some(parent) = n.parent() else { break };
        if CALLS.contains(&parent.kind()) {
            let callee = parent
                .child_by_field_name("function")
                .or_else(|| parent.child_by_field_name("name"))
                .or_else(|| parent.child_by_field_name("method"));
            let Some(callee) = callee.filter(|c| c.byte_range().contains(&byte)) else {
                return NameUse::Other;
            };
            let Some(list) = parent.child_by_field_name("arguments") else {
                return NameUse::Other;
            };
            let member = MEMBER.contains(&callee.kind())
                || parent.child_by_field_name("object").is_some()
                || parent.kind() == "method_call_expression";
            return NameUse::Call(CallSite {
                list: (list.start_byte(), list.end_byte()),
                args: args(list, src),
                member,
            });
        }
        if let Some(list) = parent.child_by_field_name("parameters") {
            let named = ["name", "declarator"]
                .iter()
                .filter_map(|f| parent.child_by_field_name(f))
                .any(|f| f.byte_range().contains(&byte) && f.id() != list.id());
            if !named {
                return NameUse::Other;
            }
            return NameUse::Defines(Params {
                list: (list.start_byte(), list.end_byte()),
                params: params(lang, list, src),
            });
        }
        n = parent;
    }
    NameUse::Other
}

/// Is the name inside an import?
fn imported(name: Node<'_>) -> bool {
    let mut n = Some(name);
    while let Some(x) = n {
        let k = x.kind();
        if k.starts_with("use_") || k.starts_with("import") || k == "using_directive" {
            return true;
        }
        n = x.parent();
    }
    false
}

/// A call written inside a macro's tokens (`assert_eq!(f(a, b), c)`):
/// the name followed by a `( ... )` token tree.
fn in_tokens(name: Node<'_>, src: &str) -> Option<CallSite> {
    if name.parent()?.kind() != "token_tree" {
        return None;
    }
    let list = name.next_sibling().filter(|t| t.kind() == "token_tree")?;
    if !src[list.byte_range()].starts_with('(') {
        return None;
    }
    let member = name
        .prev_sibling()
        .is_some_and(|p| &src[p.byte_range()] == ".");
    // Arguments: the tokens between the commas at the top of the tree.
    let mut args = Vec::new();
    let mut start: Option<usize> = None;
    let mut end = 0;
    let mut cur = list.walk();
    for t in list.children(&mut cur) {
        let text = &src[t.byte_range()];
        match text {
            "(" if t.start_byte() == list.start_byte() => {}
            ")" if t.end_byte() == list.end_byte() => {}
            "," => {
                if let Some(a) = start.take() {
                    args.push((a, end));
                }
            }
            _ => {
                start.get_or_insert(t.start_byte());
                end = t.end_byte();
            }
        }
    }
    if let Some(a) = start {
        args.push((a, end));
    }
    Some(CallSite {
        list: (list.start_byte(), list.end_byte()),
        args: args
            .into_iter()
            .map(|span| Arg {
                span,
                keyword: None,
                spread: false,
            })
            .collect(),
        member,
    })
}

fn listed(list: Node<'_>) -> Vec<Node<'_>> {
    let mut cur = list.walk();
    list.named_children(&mut cur)
        .filter(|c| !c.kind().contains("comment"))
        .collect()
}

fn args(list: Node<'_>, src: &str) -> Vec<Arg> {
    listed(list)
        .into_iter()
        .map(|a| {
            let kind = a.kind();
            let keyword = (kind == "keyword_argument")
                .then(|| a.child_by_field_name("name"))
                .flatten()
                .map(|n| src[n.byte_range()].to_owned());
            let spread = kind.contains("splat") || kind.contains("spread");
            Arg {
                span: (a.start_byte(), a.end_byte()),
                keyword,
                spread,
            }
        })
        .collect()
}

fn params(lang: Lang, list: Node<'_>, src: &str) -> Vec<Param> {
    listed(list)
        .into_iter()
        .enumerate()
        .map(|(i, p)| {
            let name = param_name(p, src);
            let receiver = p.kind() == "self_parameter"
                || (lang.name() == "python" && i == 0 && matches!(name.as_str(), "self" | "cls"));
            Param {
                span: (p.start_byte(), p.end_byte()),
                name,
                receiver,
            }
        })
        .collect()
}

/// The name a parameter binds: through `pattern` / `name` / `declarator`,
/// else its first identifier.
fn param_name(p: Node<'_>, src: &str) -> String {
    let start = ["pattern", "name", "declarator"]
        .iter()
        .find_map(|f| p.child_by_field_name(f))
        .unwrap_or(p);
    let mut stack = vec![start];
    while let Some(n) = stack.pop() {
        let k = n.kind();
        if k == "self" || k.ends_with("identifier") && !k.contains("type") {
            return src[n.byte_range()].to_owned();
        }
        let mut cur = n.walk();
        let kids: Vec<Node<'_>> = n.named_children(&mut cur).collect();
        stack.extend(kids.into_iter().rev());
    }
    src[p.byte_range()].to_owned()
}

#[cfg(all(test, feature = "rust", feature = "python"))]
mod tests {
    use super::*;

    #[test]
    fn calls_and_definitions_by_their_names() {
        let rs = "impl A {\n    fn go(&mut self, a: u32, mut b: String) {}\n}\nfn main() {\n    x.go(1, s);\n    A::go(&mut x, 1, s);\n    let f = A::go;\n}\n";
        let at = |w: &str, nth: usize| rs.match_indices(w).nth(nth).unwrap().0;
        let NameUse::Defines(d) = name_use(Lang::Rust, rs, at("go", 0)) else {
            panic!()
        };
        let names: Vec<_> = d
            .params
            .iter()
            .map(|p| (p.name.as_str(), p.receiver))
            .collect();
        assert_eq!(names, [("self", true), ("a", false), ("b", false)]);
        let NameUse::Call(c) = name_use(Lang::Rust, rs, at("go", 1)) else {
            panic!()
        };
        assert!(c.member && c.args.len() == 2);
        assert_eq!(&rs[c.list.0..c.list.1], "(1, s)");
        let NameUse::Call(c) = name_use(Lang::Rust, rs, at("go", 2)) else {
            panic!()
        };
        assert!(!c.member && c.args.len() == 3);
        assert_eq!(name_use(Lang::Rust, rs, at("go", 3)), NameUse::Other);
        let m = "use a::{go, b};\nfn t() {\n    assert_eq!(go(x, y(1, 2)), 3);\n}\n";
        let at = |w: &str, nth: usize| m.match_indices(w).nth(nth).unwrap().0;
        assert_eq!(name_use(Lang::Rust, m, at("go", 0)), NameUse::Imported);
        let NameUse::Call(c) = name_use(Lang::Rust, m, at("go", 1)) else {
            panic!()
        };
        let args: Vec<_> = c.args.iter().map(|a| &m[a.span.0..a.span.1]).collect();
        assert_eq!(args, ["x", "y(1, 2)"]);
        let py =
            "class C:\n    def run(self, a, b=1):\n        pass\n\nC().run(1, b=2)\nrun(*xs)\n";
        let at = |w: &str, nth: usize| py.match_indices(w).nth(nth).unwrap().0;
        let NameUse::Defines(d) = name_use(Lang::Python, py, at("run", 0)) else {
            panic!()
        };
        let names: Vec<_> = d
            .params
            .iter()
            .map(|p| (p.name.as_str(), p.receiver))
            .collect();
        assert_eq!(names, [("self", true), ("a", false), ("b", false)]);
        let NameUse::Call(c) = name_use(Lang::Python, py, at("run", 1)) else {
            panic!()
        };
        assert!(c.member);
        assert_eq!(c.args[1].keyword.as_deref(), Some("b"));
        let NameUse::Call(c) = name_use(Lang::Python, py, at("run", 2)) else {
            panic!()
        };
        assert!(c.args[0].spread);
    }
}
