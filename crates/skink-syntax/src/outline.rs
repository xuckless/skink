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
    let c_name = c_declared(node);
    let word = match node.kind() {
        // C / C++ prototypes and method declarations (`int f(int);`).
        "declaration" | "field_declaration" if c_name.is_some_and(|(_, f)| f) => "fn",
        // C / C++ `extern` variables at file or namespace scope: a header's
        // globals and hook pointers (`extern int (*g_hook)(int);`).
        "declaration" if c_name.is_some() && c_extern(node, text) => "var",
        // JS / TS module-level `const X = ...`: a function when its value is.
        "variable_declarator" if js_top_level(node) => {
            if node.child_by_field_name("name")?.kind() != "identifier" {
                return None;
            }
            match node.child_by_field_name("value").map(|v| v.kind()) {
                Some("arrow_function" | "function_expression" | "function") => "fn",
                _ => match node.parent().and_then(|p| p.child(0)).map(|k| k.kind()) {
                    Some("const") => "const",
                    _ => "var",
                },
            }
        }
        // `struct stat st;` and `class A;` use or announce a type: only
        // the one with a body defines it.
        "struct_specifier" | "class_specifier" | "enum_specifier" | "union_specifier"
            if node.child_by_field_name("body").is_none() =>
        {
            return None;
        }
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
        "union_item" | "union_specifier" => "union",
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
    let name = field("name")
        .or_else(|| c_name.map(|(n, _)| n))
        .or_else(|| field("type"))
        .or_else(|| {
            // Zig `test "name"`, Go `type X ...` (name inside a type_spec).
            let mut cur = node.walk();
            let c = node
                .named_children(&mut cur)
                .find(|c| matches!(c.kind(), "type_spec" | "string" | "identifier"))?;
            Some(c.child_by_field_name("name").unwrap_or(c))
        })?;
    text.get(name.byte_range())?;
    Some((word, name))
}

/// `extern`, at file or namespace scope.
fn c_extern(node: Node<'_>, text: &str) -> bool {
    // Through include guards and other `#if` blocks.
    let mut up = node.parent();
    while let Some(p) = up.filter(|p| p.kind().starts_with("preproc_")) {
        up = p.parent();
    }
    let scope = up.is_some_and(|p| matches!(p.kind(), "translation_unit" | "declaration_list"));
    let mut cur = node.walk();
    let ext = node
        .children(&mut cur)
        .any(|c| c.kind() == "storage_class_specifier" && &text[c.byte_range()] == "extern");
    scope && ext
}

/// A declarator of a module-level `const` / `let` / `var` (exported or not).
fn js_top_level(node: Node<'_>) -> bool {
    let Some(decl) = node
        .parent()
        .filter(|p| matches!(p.kind(), "lexical_declaration" | "variable_declaration"))
    else {
        return false;
    };
    let mut up = decl.parent();
    if up.is_some_and(|p| p.kind() == "export_statement") {
        up = up.and_then(|p| p.parent());
    }
    up.is_some_and(|p| p.kind() == "program")
}

/// The name a C / C++ declarator declares (`f` in `*f(int)`, `A::m` in
/// `A::m() const`, `operator==`) and whether it names a function: its
/// innermost wrapper is a parameter list, so `(*fp)(int)` is a variable.
fn c_declared(node: Node<'_>) -> Option<(Node<'_>, bool)> {
    let mut n = node.child_by_field_name("declarator")?;
    let mut function = false;
    loop {
        let inner = match n.kind() {
            "reference_declarator" | "parenthesized_declarator" => {
                n.named_child(u32::try_from(n.named_child_count()).ok()?.checked_sub(1)?)
            }
            _ => n.child_by_field_name("declarator"),
        };
        let Some(inner) = inner else {
            return Some((n, function));
        };
        function = n.kind() == "function_declarator";
        n = inner;
    }
}

/// Every definition in `src`, in source order (parents before children).
pub fn outline(lang: Lang, src: &str) -> Vec<Symbol> {
    let Some(tree) = lang.parser().and_then(|mut p| p.parse(src, None)) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    // (node, definitions above it)
    // Which of `out` are C++ namespaces: those holding no definition (only
    // forward declarations) are left out.
    let mut namespace = Vec::new();
    let mut stack = vec![(tree.root_node(), 0usize)];
    while let Some((node, depth)) = stack.pop() {
        let mut below = depth;
        if let Some((kind, name)) = definition(node, src) {
            let text = &src[name.byte_range()];
            // `Type::method` is named in full but found at `method`, which
            // is what a language server answers for.
            let mut at = name;
            while at.kind() == "qualified_identifier" {
                match at.child_by_field_name("name") {
                    Some(n) => at = n,
                    None => break,
                }
            }
            let line_start = src[..at.start_byte()].rfind('\n').map_or(0, |i| i + 1);
            out.push(Symbol {
                kind,
                name: text.split_whitespace().collect::<Vec<_>>().join(" "),
                depth,
                first_line: node.start_position().row,
                last_line: node.end_position().row,
                name_line: at.start_position().row,
                name_col: src[line_start..at.start_byte()].chars().count(),
                span: (
                    crate::items::item_span(node, src).0,
                    line_end(src, node.end_byte()),
                ),
            });
            namespace.push(node.kind() == "namespace_definition");
            below += 1;
        }
        let mut cur = node.walk();
        let children: Vec<Node<'_>> = node.named_children(&mut cur).collect();
        stack.extend(children.into_iter().rev().map(|c| (c, below)));
    }
    // From the end, so a namespace holding only empty ones goes too.
    for i in (0..out.len()).rev() {
        let holds = out.get(i + 1).is_some_and(|n| n.depth > out[i].depth);
        if namespace[i] && !holds {
            out.remove(i);
        }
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
        let ts = "export class K {\n  run(): void {\n    const local = 1;\n  }\n}\ninterface I {}\nexport const TIPS = [\n  \"a\",\n];\nconst Row = () => null;\nlet n = 0, m = 1;\n";
        let o = outline(Lang::TypeScript, ts);
        let names: Vec<_> = o.iter().map(|s| (s.kind, s.name.as_str())).collect();
        assert_eq!(
            names,
            [
                ("class", "K"),
                ("fn", "run"),
                ("interface", "I"),
                ("const", "TIPS"),
                ("fn", "Row"),
                ("var", "n"),
                ("var", "m")
            ]
        );
        // `show` takes the whole exported statement.
        assert_eq!(
            &ts[o[3].span.0..o[3].span.1],
            "export const TIPS = [\n  \"a\",\n];\n"
        );
    }

    #[cfg(feature = "cpp")]
    #[test]
    fn c_and_cpp_names_come_from_declarators_not_return_types() {
        let cpp = "namespace content {\nclass WebContents;\nnamespace inner { class X; }\n}\n#ifndef GUARD\nextern int (*g_hook)(content::WebContents* c);\n#endif\nclass Shape;\nnamespace geo {\nclass Circle {\npublic:\n    explicit Circle(double r) : r_(r) {}\n    std::string name() const { return \"c\"; }\n    double area() const;\n    int (*hook)(int);\nprivate:\n    double r_;\n};\ntemplate <typename T>\nT twice(T v) { return v * 2; }\n}\ndouble geo::Circle::area() const { return 1; }\n";
        let o = outline(Lang::Cpp, cpp);
        let names: Vec<_> = o
            .iter()
            .map(|s| (s.kind, s.name.as_str(), s.depth))
            .collect();
        assert_eq!(
            names,
            [
                ("var", "g_hook", 0),
                ("mod", "geo", 0),
                ("class", "Circle", 1),
                ("fn", "Circle", 2),
                ("fn", "name", 2),
                ("fn", "area", 2),
                ("fn", "twice", 1),
                ("fn", "geo::Circle::area", 0),
            ]
        );
        // Found at `area`, where a language server answers for the method.
        let out_of_line = o.last().unwrap();
        assert_eq!((out_of_line.name_line, out_of_line.name_col), (21, 20));
        // `show` / `replace` take the template line with the function.
        let twice = &o[6];
        assert_eq!(
            &cpp[twice.span.0..twice.span.1],
            "template <typename T>\nT twice(T v) { return v * 2; }\n"
        );
        let c = "struct point { int x; };\nint *find(struct point *p);\nstatic int count(void) { struct stat st; return 0; }\n";
        let o = outline(Lang::C, c);
        let names: Vec<_> = o.iter().map(|s| (s.kind, s.name.as_str())).collect();
        assert_eq!(
            names,
            [("struct", "point"), ("fn", "find"), ("fn", "count")]
        );
    }
}
