//! The definitions in a file (functions, types, classes, modules), nested,
//! with their lines: an outline that needs no language server. Definition
//! kinds are recognised by tree-sitter node kind across grammars.

use crate::Lang;
use tree_sitter::Node;

/// One definition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Symbol {
    /// `fn`, `struct`, `class`, `impl`, ...
    pub kind: &'static str,
    pub name: String,
    /// Definitions it is inside (0 = top level).
    pub depth: usize,
    /// 0-based lines of the definition itself.
    pub first_line: usize,
    pub last_line: usize,
    /// Where its name is: 0-based line and char column.
    pub name_line: usize,
    pub name_col: usize,
    /// Bytes of the definition with the doc comments, attributes and
    /// decorators right above it, in whole lines: what `show` prints and
    /// `replace` replaces.
    pub span: (usize, usize),
}

/// The word for a definition node and the node holding its name.
pub(crate) fn definition<'t>(node: Node<'t>, text: &str) -> Option<(&'static str, Node<'t>)> {
    let word = match node.kind() {
        "function_item"
        | "function_declaration"
        | "function_definition"
        | "method_declaration"
        | "method_definition"
        | "func_literal"
        | "function_signature_item"
        | "method" => "fn",
        "impl_item" => "impl",
        "struct_item" | "struct_specifier" => "struct",
        "enum_item" | "enum_declaration" | "enum_specifier" => "enum",
        "union_item" => "union",
        "trait_item" => "trait",
        "mod_item" | "module" | "namespace_definition" => "mod",
        "class_declaration" | "class_definition" | "class" | "class_specifier" => "class",
        "interface_declaration" => "interface",
        "type_declaration" | "type_item" | "type_alias_declaration" => "type",
        "const_item" | "static_item" => "const",
        "macro_definition" => "macro",
        "test_declaration" => "test",
        _ => return None,
    };
    let field = |f: &str| node.child_by_field_name(f);
    let name = field("name").or_else(|| field("type")).or_else(|| {
        // Zig `test "name"`, Go `type X ...` (name inside a type_spec).
        let mut cur = node.walk();
        let c = node
            .named_children(&mut cur)
            .find(|c| matches!(c.kind(), "type_spec" | "string" | "identifier"))?;
        Some(c.child_by_field_name("name").unwrap_or(c))
    })?;
    // A C function's name sits inside its declarator.
    let name = match name.kind() {
        "function_declarator" | "pointer_declarator" => {
            name.child_by_field_name("declarator").unwrap_or(name)
        }
        _ => name,
    };
    text.get(name.byte_range())?;
    Some((word, name))
}

/// Every definition in `src`, in source order (parents before children).
pub fn outline(lang: Lang, src: &str) -> Vec<Symbol> {
    let Some(tree) = lang.parser().and_then(|mut p| p.parse(src, None)) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    // (node, definitions above it)
    let mut stack = vec![(tree.root_node(), 0usize)];
    while let Some((node, depth)) = stack.pop() {
        let mut below = depth;
        if let Some((kind, name)) = definition(node, src) {
            let text = &src[name.byte_range()];
            let line_start = src[..name.start_byte()].rfind('\n').map_or(0, |i| i + 1);
            out.push(Symbol {
                kind,
                name: text.split_whitespace().collect::<Vec<_>>().join(" "),
                depth,
                first_line: node.start_position().row,
                last_line: node.end_position().row,
                name_line: name.start_position().row,
                name_col: src[line_start..name.start_byte()].chars().count(),
                span: (
                    crate::items::item_span(node, src).0,
                    line_end(src, node.end_byte()),
                ),
            });
            below += 1;
        }
        let mut cur = node.walk();
        let children: Vec<Node<'_>> = node.named_children(&mut cur).collect();
        stack.extend(children.into_iter().rev().map(|c| (c, below)));
    }
    out
}

/// The byte after the line `byte` is on (its `\n` included).
fn line_end(src: &str, byte: usize) -> usize {
    src[byte..].find('\n').map_or(src.len(), |i| byte + i + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rust_python_and_typescript_definitions_nest_with_their_lines() {
        let rs = "/// Doc.\n#[derive(Debug)]\nstruct A;\n\nimpl A {\n    fn go(&self) {}\n}\n\nfn main() {}\n";
        let o = outline(Lang::Rust, rs);
        let names: Vec<_> = o
            .iter()
            .map(|s| (s.kind, s.name.as_str(), s.depth))
            .collect();
        assert_eq!(
            names,
            [
                ("struct", "A", 0),
                ("impl", "A", 0),
                ("fn", "go", 1),
                ("fn", "main", 0)
            ]
        );
        assert_eq!((o[2].first_line, o[2].name_line, o[2].name_col), (5, 5, 7));
        // The doc comment and attribute come with the struct.
        assert_eq!(
            &rs[o[0].span.0..o[0].span.1],
            "/// Doc.\n#[derive(Debug)]\nstruct A;\n"
        );
        let py = "class C:\n    def m(self):\n        pass\n\ndef f():\n    pass\n";
        let o = outline(Lang::Python, py);
        let names: Vec<_> = o
            .iter()
            .map(|s| (s.kind, s.name.as_str(), s.depth))
            .collect();
        assert_eq!(names, [("class", "C", 0), ("fn", "m", 1), ("fn", "f", 0)]);
        let ts = "export class K {\n  run(): void {}\n}\ninterface I {}\n";
        let o = outline(Lang::TypeScript, ts);
        let names: Vec<_> = o.iter().map(|s| (s.kind, s.name.as_str())).collect();
        assert_eq!(names, [("class", "K"), ("fn", "run"), ("interface", "I")]);
    }
}
