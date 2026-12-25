//! From the syntax tree of a source file to its functions, types and methods. One list of node kinds for all languages:
//! the grammars use the same names for the same things, or names of their own.

use super::map::words::{self, Counts};
use crate::syntax;
use std::cell::Cell;
use std::collections::HashMap;
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;
use tree_sitter::{Language, Node, ParseOptions, ParseState, Parser};

/// Nodes inside each other that are looked at.
const DEPTH: usize = 64;
/// Bytes of a signature that are read, and characters that are shown.
const SIG_READ: usize = 2000;
const SIG_SHOW: usize = 160;
const NAME_MAX: usize = 200;
/// Bytes for the items of a file: many of them, deep inside long names, could need a thousand times the file.
const SIZE_MAX: usize = 16 << 20;

/// Names that a file uses are counted if they are so long, and so many of them.
const USED: std::ops::RangeInclusive<usize> = 3..=80;
const USES_MAX: usize = 20_000;

/// Nodes with a `name` that are something to list.
const DEFS: &[&str] = &[
    // Rust
    "function_item", "function_signature_item", "struct_item", "union_item", "enum_item", "trait_item", "mod_item", "type_item", "associated_type", "const_item", "static_item",
    "macro_definition",
    // Python
    "function_definition", "class_definition",
    // C and C++
    "preproc_def", "preproc_function_def", "alias_declaration", "concept_definition",
    // JavaScript and TypeScript
    "function_declaration", "generator_function_declaration", "class_declaration", "abstract_class_declaration", "method_definition", "abstract_method_signature",
    "interface_declaration", "type_alias_declaration", "enum_declaration", "internal_module", "module",
];

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Kind {
    Def,
    /// Only says that it is there; the code is somewhere else (C, C++, overloads of TypeScript).
    Declared,
    /// `impl`: more of a type that has its own definition.
    Part,
}

#[derive(Debug)]
pub(super) struct Item {
    /// Its name behind the names of what it is in: `Agent`, `run`.
    pub(super) path: Vec<String>,
    /// A second name: `typedef struct node {…} node_t`.
    pub(super) also: Option<String>,
    /// First and last line, from 1.
    pub(super) lines: (usize, usize),
    pub(super) sig: String,
    pub(super) kind: Kind,
    /// False: it is found by its name, but not in the outline (constants of C, unit tests of Rust).
    pub(super) shown: bool,
    pub(super) inner: Vec<Item>,
}

impl Item {
    pub(super) fn count(&self) -> usize {
        1 + self.inner.iter().map(Item::count).sum::<usize>()
    }
}

pub(super) struct Items {
    pub(super) list: Vec<Item>,
    /// Every name in the code and how often it is there, also where it is defined. Not those in comments and texts.
    pub(super) uses: Counts,
    /// The file has syntax errors.
    pub(super) broken: bool,
    /// About how many bytes they need.
    pub(super) size: usize,
}

/// None: it took too long or too much memory, or the user stopped it.
pub(super) fn items(src: Vec<u8>, lang: &Language, until: Instant, cancel: &AtomicBool) -> Option<Items> {
    let lang = lang.clone();
    syntax::limited(src.len(), until, cancel, move |stop| {
        let mut parser = Parser::new();
        parser.set_language(&lang).ok()?;
        let mut go_on = |_: &ParseState| if stop.load(Ordering::SeqCst) { ControlFlow::Break(()) } else { ControlFlow::Continue(()) };
        let mut text = |i: usize, _| src.get(i..).unwrap_or(&[]);
        let tree = parser.parse_with_options(&mut text, None, Some(ParseOptions::new().progress_callback(&mut go_on)))?;
        let mut out = Vec::new();
        let source = Source { text: &src, size: Cell::new(0) };
        source.inside(tree.root_node(), &[], DEPTH, &mut out);
        let uses = source.uses(tree.root_node(), stop)?;
        (source.size.get() <= SIZE_MAX).then(|| Items { list: out, uses, broken: tree.root_node().has_error(), size: source.size.get() })
    })?
}

/// What is around an item: `export`, `template <…>`, decorators.
#[derive(Clone, Copy)]
struct Around<'t> {
    node: Node<'t>,
    exported: bool,
}

struct Source<'a> {
    text: &'a [u8],
    /// Bytes of all items so far.
    size: Cell<usize>,
}

impl Source<'_> {
    fn text(&self, from: usize, to: usize) -> String {
        let end = to.min(self.text.len());
        String::from_utf8_lossy(&self.text[from.min(end)..end]).into_owned()
    }

    fn push(&self, out: &mut Vec<Item>, i: Item) {
        let size = i.sig.len() + i.path.iter().map(|p| p.len() + 40).sum::<usize>() + size_of::<Item>();
        self.size.set(self.size.get() + size);
        if self.size.get() <= SIZE_MAX {
            out.push(i);
        }
    }

    /// The names in the code. None: it was stopped.
    fn uses(&self, root: Node, stop: &AtomicBool) -> Option<Counts> {
        let mut found: HashMap<&[u8], u32> = HashMap::new();
        let (mut c, mut seen) = (root.walk(), 0u32);
        loop {
            seen += 1;
            if seen % 4096 == 0 && stop.load(Ordering::SeqCst) {
                return None;
            }
            let n = c.node();
            if n.child_count() == 0 && n.kind().ends_with("identifier") && USED.contains(&n.byte_range().len()) {
                let name = self.text.get(n.byte_range()).unwrap_or(&[]);
                if found.len() < USES_MAX || found.contains_key(name) {
                    *found.entry(name).or_default() += 1;
                }
            }
            if c.goto_first_child() {
                continue;
            }
            while !c.goto_next_sibling() {
                if !c.goto_parent() {
                    let mut all: Counts = found.into_iter().map(|(n, k)| (words::number(&String::from_utf8_lossy(n)), k)).collect();
                    all.sort_unstable();
                    return Some(all);
                }
            }
        }
    }

    fn name(&self, n: Node) -> String {
        self.text(n.start_byte(), n.end_byte().min(n.start_byte() + NAME_MAX)).split_whitespace().collect::<Vec<_>>().join(" ")
    }

    /// All items directly in this node.
    fn inside(&self, node: Node, path: &[String], depth: usize, out: &mut Vec<Item>) {
        if depth == 0 || self.size.get() > SIZE_MAX {
            return;
        }
        // attributes of Rust, and decorators of methods in TypeScript, stand before their item
        let (mut attr, mut test) = (None, false);
        let mut cursor = node.walk();
        for n in node.named_children(&mut cursor) {
            match n.kind() {
                "attribute_item" | "decorator" => {
                    attr = attr.or(Some(n.start_position().row));
                    test |= self.name(n).contains("cfg(test)");
                }
                "line_comment" | "block_comment" | "comment" => {}
                _ => {
                    let first = out.len();
                    self.item(n, None, path, depth - 1, out);
                    if let (Some(row), Some(i)) = (attr, out.get_mut(first)) {
                        i.lines.0 = i.lines.0.min(row + 1);
                    }
                    if test {
                        out[first..].iter_mut().flat_map(|i| &mut i.inner).for_each(|i| i.shown = false);
                    }
                    (attr, test) = (None, false);
                }
            }
        }
    }

    fn item<'t>(&self, n: Node<'t>, around: Option<Around<'t>>, path: &[String], depth: usize, out: &mut Vec<Item>) {
        if depth == 0 || self.size.get() > SIZE_MAX {
            return;
        }
        let field = |f: &str| n.child_by_field_name(f);
        let named = |f: &str| field(f).map(|x| self.name(x));
        let outer = around.map_or(n, |a| a.node);
        // `class SOME_EXPORT Name {…}`: the grammar does not know the macro and takes it all for a function
        let exported_class = n.kind() == "function_definition" && field("type").is_some_and(|t| matches!(t.kind(), "class_specifier" | "struct_specifier"));
        // its names, its kind, and where its signature ends if not at its body
        let (names, kind, end) = match n.kind() {
            // only something around items
            "ERROR" | "declaration_list" | "linkage_specification" | "foreign_mod_item" | "preproc_if" | "preproc_ifdef" | "preproc_elif" | "preproc_elifdef" | "preproc_else"
            | "if_statement" | "elif_clause" | "else_clause" | "try_statement" | "except_clause" | "finally_clause" | "block" | "statement_block"
            | "expression_statement" | "labeled_statement" => return self.inside(n, path, depth, out),
            "ambient_declaration" => {
                let mut c = n.walk();
                return n.named_children(&mut c).for_each(|x| self.item(x, Some(Around { node: n, exported: true }), path, depth - 1, out));
            }
            "decorated_definition" | "export_statement" | "template_declaration" => return self.wrapped(n, around, path, depth, out),
            "namespace_definition" => {
                let path: Vec<String> = path.iter().cloned().chain(named("name").map(|t| segments(&t)).unwrap_or_default()).collect();
                return field("body").into_iter().for_each(|b| self.inside(b, &path, depth, out));
            }
            "type_definition" => return self.typedef(n, path, depth, out),
            "lexical_declaration" | "variable_declaration" => {
                let mut c = n.walk();
                let all = n.named_children(&mut c).filter(|v| v.kind() == "variable_declarator");
                return all.for_each(|v| self.variable(v, Around { node: outer, exported: around.is_some_and(|a| a.exported) }, "name", path, depth, out));
            }
            "field_definition" => return self.variable(n, Around { node: n, exported: false }, "property", path, depth, out),
            "public_field_definition" => return self.variable(n, Around { node: n, exported: false }, "name", path, depth, out),
            "assignment_expression" => return self.variable(n, Around { node: n, exported: false }, "left", path, depth, out),
            // functions of C, and the other things with a type in front
            "function_definition" | "declaration" | "field_declaration" if field("name").is_none() => match field("declarator").and_then(|d| self.declared(d)) {
                Some((t, true)) => (segments(&t), if n.kind() == "function_definition" { Kind::Def } else { Kind::Declared }, None),
                Some((t, false)) if exported_class => (vec![t], Kind::Def, None),
                _ => return field("type").into_iter().for_each(|t| self.item(t, None, path, depth - 1, out)),
            },
            "struct_specifier" | "union_specifier" | "enum_specifier" | "class_specifier" if field("body").is_some() => (segments(&named("name").unwrap_or_default()), Kind::Def, None),
            "impl_item" => (segments(&named("type").unwrap_or_default()), Kind::Part, None),
            "mod_item" if field("body").is_none() => return,
            // not one without a value: that only keeps a header from being read twice
            "preproc_def" if field("value").is_none() => return,
            k => {
                let end = match k {
                    "macro_definition" => field("name").map(|x| x.end_byte()),
                    "preproc_function_def" => field("value").map(|x| x.start_byte()),
                    _ => None,
                };
                let kind = match k {
                    "function_signature" | "method_signature" => Kind::Declared,
                    _ if DEFS.contains(&k) => Kind::Def,
                    _ => return,
                };
                (named("name").filter(|t| t != "_").into_iter().collect(), kind, end)
            }
        };
        if names.is_empty() {
            return;
        }
        let path: Vec<String> = path.iter().cloned().chain(names).collect();
        let mut inner = Vec::new();
        let function = (n.kind().contains("function") && !exported_class) || n.kind() == "method_definition";
        if let Some(b) = field("body").filter(|_| n.kind() != "interface_declaration") {
            // functions inside of functions are left out, but with a missing bracket all that follows is inside
            if !function || n.has_error() {
                self.inside(b, &path, depth, &mut inner);
                inner.retain(|i| !function || i.kind == Kind::Def);
            }
        }
        let end = end.or(field("body").map(|b| b.start_byte())).unwrap_or(outer.end_byte());
        self.push(out, Item { path, also: None, lines: lines(outer), sig: self.signature(outer, end), kind, shown: n.kind() != "preproc_def", inner });
    }

    /// Something with decorators, `export` or `template <…>` in front, which belong to it.
    fn wrapped(&self, n: Node, around: Option<Around>, path: &[String], depth: usize, out: &mut Vec<Item>) {
        let exported = n.kind() == "export_statement";
        let around = Around { node: around.map_or(n, |a| a.node), exported: exported || around.is_some_and(|a| a.exported) };
        let last = || n.named_child((n.named_child_count() as u32).saturating_sub(1)).filter(|_| !exported);
        let value = n.child_by_field_name("value");
        let Some(x) = n.child_by_field_name("definition").or_else(|| n.child_by_field_name("declaration")).or(value).or_else(last) else { return };
        let before = out.len();
        self.item(x, Some(around), path, depth - 1, out);
        if value.is_some() && out.len() == before {
            let end = x.child_by_field_name("body").map_or(around.node.end_byte(), |b| b.start_byte());
            let path = path.iter().cloned().chain(["default".to_string()]).collect();
            self.push(out, Item { path, also: None, lines: lines(around.node), sig: self.signature(around.node, end), kind: Kind::Def, shown: true, inner: Vec::new() });
        }
    }

    /// `const f = () => …`, `exports.f = function …`, a field with a function: what the value is decides.
    fn variable(&self, n: Node, around: Around, name: &str, path: &[String], depth: usize, out: &mut Vec<Item>) {
        let Some(name) = n.child_by_field_name(name).filter(|x| !x.kind().ends_with("pattern")) else { return };
        let value = n.child_by_field_name("value").or_else(|| n.child_by_field_name("right"));
        let code = value.filter(|v| matches!(v.kind(), "arrow_function" | "function_expression" | "generator_function" | "class"));
        if code.is_none() && !around.exported {
            return;
        }
        let ways = ["module", "exports", "prototype", "window", "globalThis", "this"];
        let own = self.name(name);
        if own.contains(['(', '[']) {
            return; // `$('x').onclick = …`
        }
        let names = own.split('.').filter(|s| !ways.contains(s)).map(str::to_string);
        let path: Vec<String> = path.iter().cloned().chain(names).collect();
        let body = code.and_then(|v| v.child_by_field_name("body"));
        let mut inner = Vec::new();
        if let Some(b) = body.filter(|b| b.kind() == "class_body") {
            self.inside(b, &path, depth, &mut inner);
        }
        let sig = self.signature(around.node, body.map_or(around.node.end_byte(), |b| b.start_byte()));
        self.push(out, Item { path, also: None, lines: lines(around.node), sig, kind: Kind::Def, shown: true, inner });
    }

    fn typedef(&self, n: Node, path: &[String], depth: usize, out: &mut Vec<Item>) {
        let Some(declarator) = n.child_by_field_name("declarator") else { return };
        let Some((name, _)) = self.declared(declarator) else { return };
        let kind = n.child_by_field_name("type");
        let body = kind.and_then(|t| t.child_by_field_name("body"));
        let path: Vec<String> = path.iter().cloned().chain([name.clone()]).collect();
        let mut inner = Vec::new();
        let mut sig = self.signature(n, body.map_or(n.end_byte(), |b| b.start_byte()));
        if let Some(b) = body {
            sig = format!("{} {}", sig, name);
            if b.kind() == "field_declaration_list" {
                self.inside(b, &path, depth, &mut inner);
            }
        }
        let tag = kind.filter(|_| body.is_some()).and_then(|t| t.child_by_field_name("name")).map(|t| self.name(t)).filter(|t| *t != name);
        self.push(out, Item { path, also: tag, lines: lines(n), sig, kind: Kind::Def, shown: true, inner });
    }

    /// The name in a declarator of C or C++, and whether it is a function (not a pointer to one).
    fn declared(&self, mut d: Node) -> Option<(String, bool)> {
        let mut function = false;
        for _ in 0..DEPTH {
            match d.kind() {
                "function_declarator" => function = true,
                "pointer_declarator" | "array_declarator" | "init_declarator" | "reference_declarator" | "parenthesized_declarator" | "attributed_declarator" => {}
                "operator_cast" => return Some((self.name(d).split('(').next()?.trim().to_string(), true)),
                _ => return Some((self.name(d), function)),
            }
            let next = d.child_by_field_name("declarator").or_else(|| d.named_child(0))?;
            function &= next.kind() != "parenthesized_declarator";
            d = next;
        }
        None
    }

    /// The first line of an item without its body, in one line and not too long.
    fn signature(&self, outer: Node, end: usize) -> String {
        let mut c = outer.walk();
        let from = outer.children(&mut c).find(|x| !matches!(x.kind(), "decorator" | "comment")).map_or(outer.start_byte(), |x| x.start_byte());
        let text = self.text(from, end.max(from).min(from + SIG_READ));
        let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let line = line.trim_end_matches([' ', '{', ':', ';']);
        match line.char_indices().nth(SIG_SHOW) {
            Some((i, _)) => format!("{}…", &line[..i]),
            None => line.to_string(),
        }
    }
}

fn lines(n: Node) -> (usize, usize) {
    let (a, b) = (n.start_position(), n.end_position());
    // some nodes end with the line break
    let last = if b.column == 0 && b.row > a.row { b.row } else { b.row + 1 };
    (a.row + 1, last)
}

/// `a::Foo<T>::run`: a, Foo, run.
pub(super) fn segments(name: &str) -> Vec<String> {
    let (scope, operator) = match name.find("operator") {
        Some(i) if i == 0 || name[..i].ends_with(':') => name.split_at(i),
        _ => (name, ""),
    };
    let (mut plain, mut open) = (String::new(), 0usize);
    for c in scope.chars() {
        match c {
            '<' => open += 1,
            '>' => open = open.saturating_sub(1),
            _ if open == 0 => plain.push(c),
            _ => {}
        }
    }
    let parts = plain.split("::").map(|s| s.trim().trim_start_matches('&').to_string());
    parts.chain([operator.to_string()]).filter(|s| !s.is_empty()).collect()
}
