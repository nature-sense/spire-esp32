// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! Tree-sitter AST extraction for the source modules.
//!
//! Both the CMake module (C/C++) and the Rust source module hand their
//! `ParseSourceFile` message here. The walk is *language-parameterized*: one
//! CST traversal, one emitted model, two grammar-specific mapping tables.
//!
//! What is emitted is the **symbol/type graph**, not the raw CST: every
//! declaration that names something becomes an [`AstNodeData`], nested
//! declarations are linked with `child` edges, and identifiers inside function
//! bodies are resolved against the declarations of the same file to produce
//! `calls` / `references` edges. Everything else the CST carries (expressions,
//! statements) is walked for declarations but never stored.
//!
//! The four semantic categories the graph stores (`function`, `class`,
//! `variable`, `import`) are deliberately coarse — the precise grammar kind
//! rides in [`AstNodeData::kind`] (`struct` vs `class`, `trait`, `impl`,
//! `module`, `field`, `parameter`, `let`, `const`, …), because that is what the
//! `astFunction`/`astClass`/`astVariable`/`astImport` node surface and the
//! `GraphSymbol` projection already read.
//!
//! Resolution is **single-file**: a name only resolves to a declaration in the
//! same file. Cross-file/crate resolution is the caller's (`project_query`'s
//! symbol index), not the parser's.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::Path;

use tree_sitter::Node;

use super::generic_helpers::sha256_hex;
use super::{AstEdgeData, AstNodeData, AstParseResult};

/// Which grammar a walk uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lang {
    Cpp,
    Rust,
}

impl Lang {
    fn language_name(self) -> &'static str {
        match self {
            Lang::Cpp => "C/C++",
            Lang::Rust => "Rust",
        }
    }

    fn grammar(self) -> tree_sitter::Language {
        match self {
            Lang::Cpp => tree_sitter_cpp::LANGUAGE.into(),
            Lang::Rust => tree_sitter_rust::LANGUAGE.into(),
        }
    }
}

/// Parse a C/C++ file from disk into the symbol/type graph.
pub fn parse_cpp_file(file_path: &Path) -> Result<AstParseResult, String> {
    let content = std::fs::read_to_string(file_path)
        .map_err(|e| format!("Failed to read {}: {e}", file_path.display()))?;
    Ok(parse_cpp(file_path, &content))
}

/// Parse a Rust file from disk into the symbol/type graph.
pub fn parse_rust_file(file_path: &Path) -> Result<AstParseResult, String> {
    let content = std::fs::read_to_string(file_path)
        .map_err(|e| format!("Failed to read {}: {e}", file_path.display()))?;
    Ok(parse_rust(file_path, &content))
}

/// Parse C/C++ source held in memory (the file path is only recorded).
pub fn parse_cpp(file_path: &Path, content: &str) -> AstParseResult {
    parse(file_path, Lang::Cpp, content)
}

/// Parse Rust source held in memory (the file path is only recorded).
pub fn parse_rust(file_path: &Path, content: &str) -> AstParseResult {
    parse(file_path, Lang::Rust, content)
}

fn parse(file_path: &Path, lang: Lang, content: &str) -> AstParseResult {
    let content_hash = sha256_hex(content);
    let mut parser = tree_sitter::Parser::new();
    let empty = AstParseResult {
        file_path: file_path.to_string_lossy().to_string(),
        language: lang.language_name().to_string(),
        content_hash: content_hash.clone(),
        has_errors: true,
        nodes: Vec::new(),
        edges: Vec::new(),
    };
    if parser.set_language(&lang.grammar()).is_err() {
        return empty;
    }
    let Some(tree) = parser.parse(content, None) else {
        return empty;
    };

    let mut builder = Builder::new(lang, content.as_bytes());
    builder.walk(tree.root_node(), &Ctx::root());
    builder.resolve(tree.root_node());

    AstParseResult {
        file_path: file_path.to_string_lossy().to_string(),
        language: lang.language_name().to_string(),
        content_hash,
        has_errors: tree.root_node().has_error(),
        nodes: builder.nodes,
        edges: builder.edges,
    }
}

/// Walk context: what encloses the node being visited.
#[derive(Clone)]
struct Ctx {
    /// Number of emitting ancestors (0 = top level).
    depth: u32,
    /// Index of the enclosing emitted declaration, if any.
    parent: Option<usize>,
    /// Enclosing named scopes (`ns`, `Class`, `function`), outermost first.
    scope: Vec<String>,
    /// C++: the access specifier currently in force inside a class body.
    access_public: bool,
    /// True while visiting members of a class/struct body (C++) or impl/trait
    /// body (`function_item` inside it is a method).
    in_type_body: bool,
}

impl Ctx {
    fn root() -> Self {
        Self {
            depth: 0,
            parent: None,
            scope: Vec::new(),
            access_public: true,
            in_type_body: false,
        }
    }
}

/// One CST traversal that accumulates nodes, edges and the resolution inputs.
struct Builder<'a> {
    lang: Lang,
    src: &'a [u8],
    nodes: Vec<AstNodeData>,
    edges: Vec<AstEdgeData>,
    /// How many `child` edges each emitted node already has (edge ordering).
    child_counts: HashMap<usize, u32>,
    /// Simple name → emitted declaration index (first declaration wins).
    decls: HashMap<String, usize>,
    /// Byte ranges of the name nodes of declarations — never a reference.
    decl_name_ranges: Vec<Range<usize>>,
    /// Function-like declarations: (byte range of the whole node, node index).
    fn_ranges: Vec<(Range<usize>, usize)>,
}

impl<'a> Builder<'a> {
    fn new(lang: Lang, src: &'a [u8]) -> Self {
        Self {
            lang,
            src,
            nodes: Vec::new(),
            edges: Vec::new(),
            child_counts: HashMap::new(),
            decls: HashMap::new(),
            decl_name_ranges: Vec::new(),
            fn_ranges: Vec::new(),
        }
    }

    fn text(&self, node: Node<'_>) -> &'a str {
        node.utf8_text(self.src).unwrap_or("")
    }

    /// Does `node`'s subtree contain a node of `kind`?
    fn has_descendant(&self, node: Node<'_>, kind: &str) -> bool {
        let mut stack = vec![node];
        while let Some(n) = stack.pop() {
            if n.kind() == kind {
                return true;
            }
            let mut cur = n.walk();
            for c in n.children(&mut cur) {
                stack.push(c);
            }
        }
        false
    }

    /// Grammar kind → (semantic category, precise kind). `None` = structural.
    fn classify(&self, kind: &str) -> Option<(&'static str, &'static str)> {
        match self.lang {
            Lang::Cpp => match kind {
                "function_definition" => Some(("function", "function")),
                "class_specifier" => Some(("class", "class")),
                "struct_specifier" => Some(("class", "struct")),
                "union_specifier" => Some(("class", "union")),
                "enum_specifier" => Some(("class", "enum")),
                "namespace_definition" => Some(("class", "namespace")),
                "type_definition" | "alias_declaration" => Some(("class", "type_alias")),
                "preproc_include" => Some(("import", "include")),
                "preproc_def" => Some(("variable", "macro")),
                "preproc_function_def" => Some(("function", "macro")),
                "field_declaration" => Some(("variable", "field")),
                "parameter_declaration" => Some(("variable", "parameter")),
                "declaration" => Some(("variable", "variable")),
                "enumerator" => Some(("class", "variant")),
                _ => None,
            },
            Lang::Rust => match kind {
                // `fn f();` in a trait is a signature, `fn f() {}` a definition —
                // both are functions to a reader.
                "function_item" | "function_signature_item" => Some(("function", "function")),
                "struct_item" => Some(("class", "struct")),
                "enum_item" => Some(("class", "enum")),
                "union_item" => Some(("class", "union")),
                "trait_item" => Some(("class", "trait")),
                "impl_item" => Some(("class", "impl")),
                "mod_item" => Some(("class", "module")),
                "type_item" => Some(("class", "type_alias")),
                "const_item" => Some(("variable", "const")),
                "static_item" => Some(("variable", "static")),
                "macro_definition" => Some(("function", "macro")),
                "use_declaration" => Some(("import", "use")),
                "struct_field" | "field_declaration" => Some(("variable", "field")),
                "parameter" => Some(("variable", "parameter")),
                "let_declaration" => Some(("variable", "let")),
                "enum_variant" => Some(("class", "variant")),
                _ => None,
            },
        }
    }

    /// Kinds whose stored `text` is their header (their body is the children).
    fn is_container(kind: &str) -> bool {
        matches!(
            kind,
            "class"
                | "struct"
                | "union"
                | "enum"
                | "namespace"
                | "trait"
                | "impl"
                | "module"
                | "type_alias"
        )
    }

    /// Walk the tree, emitting declarations and `child` edges.
    fn walk(&mut self, node: Node<'_>, ctx: &Ctx) {
        let mut child_ctx = ctx.clone();
        if let Some(idx) = self.emit(node, ctx) {
            child_ctx.parent = Some(idx);
            child_ctx.depth = ctx.depth + 1;

            // A function body is not a type body: `void (*f)(int);` inside it is
            // a variable, not a method.
            if matches!(self.classify(node.kind()), Some(("function", _))) {
                child_ctx.in_type_body = false;
            }
            if self.lang == Lang::Cpp
                && matches!(
                    node.kind(),
                    "class_specifier" | "struct_specifier" | "union_specifier" | "enum_specifier"
                )
            {
                child_ctx.in_type_body = true;
                // `class` members default to private; `struct`/`union` to public.
                child_ctx.access_public = node.kind() != "class_specifier";
            }
            if self.lang == Lang::Rust
                && matches!(
                    node.kind(),
                    "impl_item" | "trait_item" | "struct_item" | "enum_item" | "union_item"
                )
            {
                child_ctx.in_type_body = true;
            }
            if let Some(name) = self.nodes[idx].name.clone() {
                child_ctx.scope.push(name);
            }
        }

        // A C++ class body's access specifiers apply to the members after them,
        // so this container needs ordered iteration with mutable access state.
        if self.lang == Lang::Cpp && node.kind() == "field_declaration_list" {
            let mut access = child_ctx.access_public;
            let children: Vec<Node<'_>> = {
                let mut cur = node.walk();
                node.named_children(&mut cur).collect()
            };
            for c in children {
                if c.kind() == "access_specifier" {
                    access = self.text(c).trim_start().starts_with("public");
                    continue;
                }
                let mut cc = child_ctx.clone();
                cc.access_public = access;
                self.walk(c, &cc);
            }
            return;
        }

        let children: Vec<Node<'_>> = {
            let mut cur = node.walk();
            node.named_children(&mut cur).collect()
        };
        for c in children {
            self.walk(c, &child_ctx);
        }
    }

    /// Emit one declaration node (and its `child`/`imports` edges) if the CST
    /// node names something the graph stores. Returns the new node's index.
    fn emit(&mut self, node: Node<'_>, ctx: &Ctx) -> Option<usize> {
        let (mut semantic, mut precise) = self.classify(node.kind())?;

        // Refine the coarse mapping with what the node actually declares.
        if self.lang == Lang::Cpp {
            if semantic == "variable"
                && matches!(node.kind(), "field_declaration" | "declaration")
                && self.has_descendant(node, "function_declarator")
            {
                semantic = "function";
                precise = if ctx.in_type_body {
                    "method"
                } else {
                    "function"
                };
            } else if semantic == "function" && ctx.in_type_body && precise == "function" {
                precise = "method";
            }
        }
        if self.lang == Lang::Rust && semantic == "function" && ctx.in_type_body {
            precise = "method";
        }
        // `void Widget::tick() {}` defines a member out of line: the qualifier
        // names the type it belongs to, so it is that type's method — and the
        // scope keeps the definition and the declaration the same symbol.
        let qualifier = if self.lang == Lang::Cpp && semantic == "function" && !ctx.in_type_body {
            self.cpp_qualifier(node)
        } else {
            None
        };
        if qualifier.is_some() && precise == "function" {
            precise = "method";
        }

        let (name, name_range) = self.name_of(node, semantic, precise)?;
        if name.is_empty() || name == "self" {
            return None;
        }

        let start = node.start_position();
        let end = node.end_position();
        let signature = self.signature_of(node);
        let text = if Self::is_container(precise) {
            signature.clone()
        } else {
            self.text(node).to_string()
        };
        let is_public = match self.lang {
            Lang::Cpp => !ctx.in_type_body || ctx.access_public,
            Lang::Rust => self.rust_is_public(node),
        };
        let is_async = match self.lang {
            Lang::Cpp => {
                let body = node
                    .child_by_field_name("body")
                    .map(|b| self.text(b))
                    .unwrap_or("");
                body.contains("co_await") || body.contains("co_return") || body.contains("co_yield")
            }
            Lang::Rust => self.rust_is_async(node),
        };
        let return_type = if semantic == "function" {
            self.return_type_of(node)
        } else {
            None
        };
        let data_type = if semantic == "variable" {
            node.child_by_field_name("type")
                .map(|t| self.text(t).to_string())
        } else {
            None
        };
        let (path, alias) = if semantic == "import" {
            self.import_path(node)
        } else {
            (None, None)
        };
        let scope = {
            let mut parts = ctx.scope.clone();
            parts.extend(qualifier);
            if parts.is_empty() {
                None
            } else {
                Some(parts.join("::"))
            }
        };

        let idx = self.nodes.len();
        let order = {
            let key = ctx.parent.unwrap_or(usize::MAX);
            let c = self.child_counts.entry(key).or_insert(0);
            let o = *c;
            *c += 1;
            o
        };
        self.nodes.push(AstNodeData {
            node_type: semantic.to_string(),
            kind: Some(precise.to_string()),
            name: Some(name.clone()),
            text,
            start_line: start.row as u32 + 1,
            start_col: start.column as u32,
            end_line: end.row as u32 + 1,
            end_col: end.column as u32,
            depth: ctx.depth,
            is_public,
            is_async,
            signature: Some(signature),
            return_type,
            data_type,
            scope,
            path,
            alias,
            children: Vec::new(),
        });

        if let Some(parent) = ctx.parent {
            self.nodes[parent].children.push(idx);
            self.edges.push(AstEdgeData {
                from_index: parent,
                to_index: idx,
                edge_type: "child".to_string(),
                order: Some(order),
                field: None,
                count: None,
            });
        }
        if semantic == "import" {
            // Preserve the historical import shape: the import node owns an
            // `imports` self-edge, so the edge label is queryable per file.
            self.edges.push(AstEdgeData {
                from_index: idx,
                to_index: idx,
                edge_type: "imports".to_string(),
                order: Some(idx as u32),
                field: Some(precise.to_string()),
                count: None,
            });
        }

        self.decl_name_ranges.push(name_range);
        self.decls.entry(name).or_insert(idx);
        if semantic == "function" {
            self.fn_ranges.push((node.byte_range(), idx));
        }
        Some(idx)
    }

    /// Name + name-node byte range for a declaration (the range is what keeps
    /// a declaration's own name out of the reference set).
    fn name_of(
        &self,
        node: Node<'_>,
        semantic: &str,
        precise: &str,
    ) -> Option<(String, Range<usize>)> {
        match self.lang {
            Lang::Cpp => self.cpp_name(node, semantic, precise),
            Lang::Rust => self.rust_name(node, semantic, precise),
        }
    }

    fn cpp_name(
        &self,
        node: Node<'_>,
        _semantic: &str,
        _precise: &str,
    ) -> Option<(String, Range<usize>)> {
        match node.kind() {
            "preproc_include" => {
                let path = node.child_by_field_name("path")?;
                let name = strip_include_delims(self.text(path));
                if name.is_empty() {
                    None
                } else {
                    Some((name, path.byte_range()))
                }
            }
            "namespace_definition"
            | "class_specifier"
            | "struct_specifier"
            | "union_specifier"
            | "enum_specifier"
            | "alias_declaration" => {
                let name = node.child_by_field_name("name")?;
                self.cpp_declarator_name(name)
            }
            "enumerator" | "preproc_def" | "preproc_function_def" => {
                let name = node.child_by_field_name("name")?;
                Some((self.text(name).trim().to_string(), name.byte_range()))
            }
            _ => {
                let declarator = node.child_by_field_name("declarator")?;
                self.cpp_declarator_name(declarator)
            }
        }
    }

    /// The identifier a C++ declarator declares, peeling pointer/reference/
    /// function/qualified/template wrappers until a name is reached.
    fn cpp_declarator_name(&self, n: Node<'_>) -> Option<(String, Range<usize>)> {
        match n.kind() {
            "identifier"
            | "field_identifier"
            | "type_identifier"
            | "namespace_identifier"
            | "destructor_name"
            | "operator_name"
            | "operator_cast" => Some((self.text(n).trim().to_string(), n.byte_range())),
            "template_function" | "template_method" | "template_type" | "qualified_identifier" => n
                .child_by_field_name("name")
                .and_then(|c| self.cpp_declarator_name(c)),
            _ => {
                if let Some(d) = n.child_by_field_name("declarator") {
                    if let Some(r) = self.cpp_declarator_name(d) {
                        return Some(r);
                    }
                }
                let children: Vec<Node<'_>> = {
                    let mut cur = n.walk();
                    n.named_children(&mut cur).collect()
                };
                children.iter().find_map(|c| self.cpp_declarator_name(*c))
            }
        }
    }

    /// The type a C++ definition is qualified by (`Widget` in
    /// `void Widget::tick() {}`), if it is qualified at all.
    fn cpp_qualifier(&self, node: Node<'_>) -> Option<String> {
        let declarator = node.child_by_field_name("declarator")?;
        self.cpp_declarator_qualifier(declarator)
    }

    /// Only the `declarator` chain is followed — a qualifier inside a *parameter*
    /// (`void f(Widget::Mode m)`) says nothing about what `f` belongs to.
    fn cpp_declarator_qualifier(&self, n: Node<'_>) -> Option<String> {
        match n.kind() {
            "qualified_identifier" => {
                let scope = n.child_by_field_name("scope")?;
                let text = self.text(scope).trim().to_string();
                if text.is_empty() {
                    None
                } else {
                    Some(text)
                }
            }
            "template_function" | "template_method" => n
                .child_by_field_name("name")
                .and_then(|c| self.cpp_declarator_qualifier(c)),
            _ => n
                .child_by_field_name("declarator")
                .and_then(|d| self.cpp_declarator_qualifier(d)),
        }
    }

    fn rust_name(
        &self,
        node: Node<'_>,
        _semantic: &str,
        _precise: &str,
    ) -> Option<(String, Range<usize>)> {
        match node.kind() {
            "use_declaration" => {
                let arg = node.child_by_field_name("argument")?;
                let (path, alias) = self.rust_use_parts(arg);
                let name = alias.unwrap_or_else(|| import_name(&path));
                if name.is_empty() {
                    None
                } else {
                    Some((name, arg.byte_range()))
                }
            }
            "parameter" | "let_declaration" => {
                // Only a plain identifier names something; `let (a, b)` /
                // `&self` / destructuring patterns are not single symbols.
                let pattern = node.child_by_field_name("pattern")?;
                if pattern.kind() != "identifier" {
                    return None;
                }
                Some((self.text(pattern).to_string(), pattern.byte_range()))
            }
            "impl_item" => {
                // `impl Type` / `impl Trait for Type` — the implemented type is
                // the thing a reader names.
                let target = node.child_by_field_name("type")?;
                Some((self.text(target).trim().to_string(), target.byte_range()))
            }
            _ => {
                let name = node.child_by_field_name("name")?;
                Some((self.text(name).trim().to_string(), name.byte_range()))
            }
        }
    }

    /// Header of a declaration: everything up to its body, or the whole node.
    fn signature_of(&self, node: Node<'_>) -> String {
        let end = node
            .child_by_field_name("body")
            .map(|b| b.start_byte())
            .unwrap_or_else(|| node.end_byte());
        let raw = self.src.get(node.start_byte()..end).unwrap_or(&[]);
        String::from_utf8_lossy(raw)
            .trim()
            .trim_end_matches(';')
            .trim()
            .to_string()
    }

    fn return_type_of(&self, node: Node<'_>) -> Option<String> {
        let raw = match self.lang {
            Lang::Cpp => node
                .child_by_field_name("type")
                .map(|t| self.text(t).to_string())?,
            Lang::Rust => {
                let t = node.child_by_field_name("return_type")?;
                self.text(t)
                    .trim()
                    .strip_prefix("->")
                    .unwrap_or(self.text(t))
                    .trim()
                    .to_string()
            }
        };
        let raw = raw.trim().to_string();
        if raw.is_empty() {
            None
        } else {
            Some(raw)
        }
    }

    fn rust_is_public(&self, node: Node<'_>) -> bool {
        let children: Vec<Node<'_>> = {
            let mut cur = node.walk();
            node.children(&mut cur).collect()
        };
        children.iter().any(|c| c.kind() == "visibility_modifier")
    }

    fn rust_is_async(&self, node: Node<'_>) -> bool {
        let children: Vec<Node<'_>> = {
            let mut cur = node.walk();
            node.children(&mut cur).collect()
        };
        children
            .iter()
            .any(|c| c.kind() == "function_modifiers" && self.text(*c).contains("async"))
    }

    /// Import path (and alias) as written in the source.
    fn import_path(&self, node: Node<'_>) -> (Option<String>, Option<String>) {
        match self.lang {
            Lang::Cpp => match node.child_by_field_name("path") {
                Some(p) => (Some(strip_include_delims(self.text(p))), None),
                None => (None, None),
            },
            Lang::Rust => match node.child_by_field_name("argument") {
                Some(arg) => {
                    let (path, alias) = self.rust_use_parts(arg);
                    (Some(path), alias)
                }
                None => (None, None),
            },
        }
    }

    /// `use a::b;` / `use a::b as c;` → (path, alias).
    fn rust_use_parts(&self, arg: Node<'_>) -> (String, Option<String>) {
        if arg.kind() == "use_as_clause" {
            let path = arg
                .child_by_field_name("path")
                .map(|p| self.text(p).trim().to_string())
                .unwrap_or_default();
            let alias = arg
                .child_by_field_name("alias")
                .map(|a| self.text(a).trim().to_string());
            (path, alias)
        } else {
            (
                self.text(arg)
                    .trim()
                    .trim_end_matches(';')
                    .trim()
                    .to_string(),
                None,
            )
        }
    }

    /// Second pass: resolve identifiers in function bodies against this file's
    /// declarations, emitting one deduplicated `calls` / `references` edge per
    /// (caller, callee) pair with an occurrence count.
    ///
    /// Only edges inside a function are recorded — a reference at file scope has
    /// no caller, and the graph's `ast_calls`/`ast_references` edges are
    /// caller→callee by definition.
    fn resolve(&mut self, root: Node<'_>) {
        if self.decls.is_empty() || self.fn_ranges.is_empty() {
            return;
        }

        let mut calls: HashMap<(usize, usize), u32> = HashMap::new();
        let mut refs: HashMap<(usize, usize), u32> = HashMap::new();
        let mut call_sites: Vec<Range<usize>> = Vec::new();
        {
            let decls = &self.decls;
            let fn_ranges = &self.fn_ranges;

            let enclosing_fn = |offset: usize| -> Option<usize> {
                let mut best: Option<(usize, usize)> = None; // (span, index)
                for (range, idx) in fn_ranges {
                    if range.start <= offset && offset < range.end {
                        let span = range.end - range.start;
                        if best.map(|(b, _)| span < b).unwrap_or(true) {
                            best = Some((span, *idx));
                        }
                    }
                }
                best.map(|(_, idx)| idx)
            };

            // ── calls ──
            let mut stack = vec![root];
            while let Some(n) = stack.pop() {
                if n.kind() == "call_expression" {
                    if let Some(callee) = n.child_by_field_name("function") {
                        call_sites.push(callee.byte_range());
                        if let Some((name, _)) = self.callee_name(callee) {
                            if let Some(&to) = decls.get(&name) {
                                if let Some(from) = enclosing_fn(n.start_byte()) {
                                    if from != to {
                                        *calls.entry((from, to)).or_insert(0) += 1;
                                    }
                                }
                            }
                        }
                    }
                }
                let mut cur = n.walk();
                for c in n.children(&mut cur) {
                    stack.push(c);
                }
            }
            call_sites.sort_by_key(|r| r.start);
            let name_ranges: HashSet<(usize, usize)> = self
                .decl_name_ranges
                .iter()
                .map(|r| (r.start, r.end))
                .collect();

            // ── references ──
            let mut stack = vec![root];
            while let Some(n) = stack.pop() {
                if matches!(
                    n.kind(),
                    "identifier" | "field_identifier" | "type_identifier" | "namespace_identifier"
                ) {
                    let range = n.byte_range();
                    let is_decl_name = name_ranges.contains(&(range.start, range.end));
                    let is_callee = range_contains_any(&call_sites, range.start);
                    if !is_decl_name && !is_callee {
                        let text = self.text(n);
                        if let Some(&to) = decls.get(text) {
                            if let Some(from) = enclosing_fn(range.start) {
                                if from != to {
                                    *refs.entry((from, to)).or_insert(0) += 1;
                                }
                            }
                        }
                    }
                }
                let mut cur = n.walk();
                for c in n.children(&mut cur) {
                    stack.push(c);
                }
            }
        }

        let mut calls: Vec<((usize, usize), u32)> = calls.into_iter().collect();
        calls.sort_by_key(|(pair, _)| *pair);
        for ((from, to), count) in calls {
            self.edges.push(AstEdgeData {
                from_index: from,
                to_index: to,
                edge_type: "calls".to_string(),
                order: Some(to as u32),
                field: None,
                count: Some(count),
            });
        }

        let mut refs: Vec<((usize, usize), u32)> = refs.into_iter().collect();
        refs.sort_by_key(|(pair, _)| *pair);
        for ((from, to), count) in refs {
            self.edges.push(AstEdgeData {
                from_index: from,
                to_index: to,
                edge_type: "references".to_string(),
                order: Some(to as u32),
                field: None,
                count: Some(count),
            });
        }
    }

    /// The name a call expression invokes (`f`, `ns::f`, `obj.f`, `T::f`).
    fn callee_name(&self, n: Node<'_>) -> Option<(String, Range<usize>)> {
        match self.lang {
            Lang::Cpp => self.cpp_declarator_name(n),
            Lang::Rust => self.rust_callee_name(n),
        }
    }

    fn rust_callee_name(&self, n: Node<'_>) -> Option<(String, Range<usize>)> {
        match n.kind() {
            "identifier" | "field_identifier" | "type_identifier" => {
                Some((self.text(n).to_string(), n.byte_range()))
            }
            "scoped_identifier" | "generic_function" | "field_expression" => n
                .child_by_field_name("name")
                .or_else(|| n.child_by_field_name("field"))
                .or_else(|| n.child_by_field_name("function"))
                .and_then(|c| self.rust_callee_name(c)),
            _ => None,
        }
    }
}

/// `#include <vector>` / `#include "a.h"` → `vector` / `a.h`.
fn strip_include_delims(raw: &str) -> String {
    raw.trim()
        .trim_matches(|c| c == '<' || c == '>' || c == '"')
        .to_string()
}

/// `std::collections::HashMap` → `HashMap`; `foo::{a, b}` → `foo`; `foo::*` → `foo`.
fn import_name(path: &str) -> String {
    for seg in path.rsplit("::") {
        let candidate = seg.trim();
        if !candidate.is_empty()
            && candidate != "*"
            && candidate.chars().all(|c| c.is_alphanumeric() || c == '_')
        {
            return candidate.to_string();
        }
    }
    path.trim().to_string()
}

/// Does `sorted` (ascending by start) contain a range covering `offset`?
fn range_contains_any(sorted: &[Range<usize>], offset: usize) -> bool {
    let i = sorted.partition_point(|r| r.start <= offset);
    i > 0 && sorted[i - 1].end > offset
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Index of the first node with this name (names are unique per file in
    /// these samples unless a test asks for `all_named`).
    fn idx(result: &AstParseResult, name: &str) -> usize {
        result
            .nodes
            .iter()
            .position(|n| n.name.as_deref() == Some(name))
            .unwrap_or_else(|| {
                let names: Vec<&str> = result
                    .nodes
                    .iter()
                    .filter_map(|n| n.name.as_deref())
                    .collect();
                panic!("no node named {name}; parsed: {names:?}")
            })
    }

    fn all_named<'r>(result: &'r AstParseResult, name: &str) -> Vec<&'r AstNodeData> {
        result
            .nodes
            .iter()
            .filter(|n| n.name.as_deref() == Some(name))
            .collect()
    }

    fn node<'r>(result: &'r AstParseResult, name: &str) -> &'r AstNodeData {
        &result.nodes[idx(result, name)]
    }

    fn edge_count(result: &AstParseResult, kind: &str, from: &str, to: &str) -> Option<u32> {
        edge_count_between(result, kind, idx(result, from), idx(result, to))
    }

    fn edge_count_between(
        result: &AstParseResult,
        kind: &str,
        from: usize,
        to: usize,
    ) -> Option<u32> {
        result
            .edges
            .iter()
            .find(|e| e.edge_type == kind && e.from_index == from && e.to_index == to)
            .map(|e| e.count.unwrap_or(1))
    }

    /// Index of the first node with this name whose text contains `needle` —
    /// for the tests that must tell a declaration from its definition.
    fn idx_containing(result: &AstParseResult, name: &str, needle: &str) -> usize {
        result
            .nodes
            .iter()
            .position(|n| n.name.as_deref() == Some(name) && n.text.contains(needle))
            .unwrap_or_else(|| panic!("no node named {name} containing {needle}"))
    }

    const CPP: &str = r#"
#include <vector>

namespace demo {

struct Point {
    int x;
    int y;
};

class Shape {
    int hidden_;
public:
    virtual double area() const = 0;
    void move(int dx);
private:
    int id_;
};

void Shape::move(int dx) {
    id_ += dx;
    helper(dx);
}

static int helper(int v) {
    return v + 1;
}

} // namespace demo

int main() {
    demo::helper(1);
    demo::helper(2);
    demo::Point p;
    return 0;
}
"#;

    // ── C++ ────────────────────────────────────────────────────────────────

    /// The node surface the graph stores: one node per named declaration, with
    /// the precise kind and the access the language gives it by default.
    #[test]
    fn cpp_emits_kinds_and_visibility() {
        let r = parse_cpp(Path::new("demo.cpp"), CPP);

        let shape = node(&r, "Shape");
        assert_eq!(shape.node_type, "class");
        assert_eq!(shape.kind.as_deref(), Some("class"));

        // A `class` is private by default; a `struct` is public.
        assert!(
            !node(&r, "hidden_").is_public,
            "class member before `public:`"
        );
        assert!(!node(&r, "id_").is_public, "member after `private:`");
        assert!(node(&r, "area").is_public, "member after `public:`");
        assert!(node(&r, "x").is_public, "struct member");

        // Declarations refined from their declarator: a field that declares a
        // function is a method, and it knows its return type.
        let area = node(&r, "area");
        assert_eq!(area.node_type, "function");
        assert_eq!(area.kind.as_deref(), Some("method"));
        assert_eq!(area.return_type.as_deref(), Some("double"));

        assert_eq!(node(&r, "x").kind.as_deref(), Some("field"));
        assert_eq!(node(&r, "x").data_type.as_deref(), Some("int"));

        // A definition outside its class is that class's method — the qualifier
        // says which type it belongs to — and its header is its signature.
        let defs: Vec<&AstNodeData> = all_named(&r, "move");
        assert_eq!(defs.len(), 2, "declaration + definition");
        let definition = defs
            .iter()
            .find(|n| n.start_line == 20)
            .expect("the `void Shape::move(int dx) {` definition");
        assert_eq!(definition.kind.as_deref(), Some("method"));
        assert_eq!(definition.scope.as_deref(), Some("demo::Shape"));
        assert_eq!(
            definition.signature.as_deref(),
            Some("void Shape::move(int dx)")
        );
        assert!(
            definition.text.contains("id_ += dx"),
            "a function node's text is the whole definition"
        );
        // A free function stays a function, unqualified.
        let helper = node(&r, "helper");
        assert_eq!(helper.kind.as_deref(), Some("function"));
        assert_eq!(helper.scope.as_deref(), Some("demo"));
    }

    /// Names, scopes and byte-accurate positions are what the graph keys on.
    #[test]
    fn cpp_records_scope_and_position() {
        let r = parse_cpp(Path::new("demo.cpp"), CPP);

        assert_eq!(node(&r, "demo").kind.as_deref(), Some("namespace"));
        assert_eq!(node(&r, "Point").scope.as_deref(), Some("demo"));
        assert_eq!(node(&r, "x").scope.as_deref(), Some("demo::Point"));
        assert_eq!(node(&r, "x").start_line, 7);

        // Every node's range is inside the file and non-empty.
        for n in &r.nodes {
            assert!(
                n.end_line >= n.start_line,
                "{} ends before it starts",
                n.name.as_deref().unwrap_or("?")
            );
            assert!(!n.text.is_empty() || n.kind.as_deref() == Some("class"));
        }
    }

    /// `#include` becomes an import node carrying the path the preprocessor saw.
    #[test]
    fn cpp_include_is_an_import_with_a_path() {
        let r = parse_cpp(Path::new("demo.cpp"), CPP);
        let inc = node(&r, "vector");
        assert_eq!(inc.node_type, "import");
        assert_eq!(inc.kind.as_deref(), Some("include"));
        assert_eq!(inc.path.as_deref(), Some("vector"));
        assert!(
            r.edges.iter().any(|e| e.edge_type == "imports"),
            "import nodes keep their `imports` self-edge"
        );
    }

    /// A call resolves to the declaration of that name; a repeated call is one
    /// edge carrying the count.
    #[test]
    fn cpp_resolves_calls_with_counts() {
        let r = parse_cpp(Path::new("demo.cpp"), CPP);

        assert_eq!(edge_count(&r, "calls", "main", "helper"), Some(2));

        // The definition is the caller — the member declaration has no body.
        let def = idx_containing(&r, "move", "id_ += dx");
        assert_eq!(
            edge_count_between(&r, "calls", def, idx(&r, "helper")),
            Some(1)
        );

        // `demo::Point p;` is a use of the type, not a call of it.
        assert_eq!(edge_count(&r, "references", "main", "Point"), Some(1));
        assert_eq!(
            edge_count_between(&r, "references", def, idx(&r, "id_")),
            Some(1),
            "the definition writes the member declared in its class"
        );
    }

    // ── Rust ───────────────────────────────────────────────────────────────

    const RUST: &str = r#"
use std::collections::HashMap;
use std::fmt as fmt_alias;

pub struct Point {
    pub x: i32,
    y: i32,
}

pub enum Shape {
    Circle(f64),
    Square(f64),
}

pub trait Area {
    fn area(&self) -> f64;
}

pub mod geometry {
    pub const UNIT: f64 = 1.0;
}

impl Area for Shape {
    fn area(&self) -> f64 {
        match self {
            Shape::Circle(r) => ring_area(*r),
            Shape::Square(s) => *s * *s,
        }
    }
}

pub async fn run() -> i32 {
    let p = Point { x: 1, y: 2 };
    let total = helper(p.x);
    helper(total)
}

fn helper(v: i32) -> i32 {
    v + 1
}

fn ring_area(r: f64) -> f64 {
    ring_helper(r)
}

fn ring_helper(r: f64) -> f64 {
    r
}
"#;

    /// Rust's extra declaration forms (`struct`/`enum`/`trait`/`impl`/`mod`/
    /// `const`) stay distinguishable after projection to `astClass`.
    #[test]
    fn rust_emits_kinds_and_visibility() {
        let r = parse_rust(Path::new("demo.rs"), RUST);

        assert_eq!(node(&r, "Point").node_type, "class");
        assert_eq!(node(&r, "Point").kind.as_deref(), Some("struct"));
        assert!(node(&r, "Point").is_public);

        assert_eq!(node(&r, "Shape").kind.as_deref(), Some("enum"));
        assert_eq!(node(&r, "Circle").kind.as_deref(), Some("variant"));
        assert_eq!(node(&r, "Area").kind.as_deref(), Some("trait"));
        assert_eq!(node(&r, "geometry").kind.as_deref(), Some("module"));
        assert_eq!(node(&r, "UNIT").kind.as_deref(), Some("const"));
        assert_eq!(node(&r, "UNIT").data_type.as_deref(), Some("f64"));

        // The `impl` block is named for the type it implements.
        let impls: Vec<&AstNodeData> = all_named(&r, "Shape");
        assert!(
            impls.iter().any(|n| n.kind.as_deref() == Some("impl")),
            "impl blocks are nodes: {:?}",
            impls.iter().map(|n| n.kind.clone()).collect::<Vec<_>>()
        );

        // `pub x` next to a private `y`.
        assert!(node(&r, "x").is_public);
        assert!(node(&r, "x").data_type.as_deref() == Some("i32"));
        assert!(!node(&r, "y").is_public);
    }

    /// A `fn` inside an `impl`/`trait` is a method; `async` and the return type
    /// are carried, not inferred later.
    #[test]
    fn rust_marks_methods_async_and_return_types() {
        let r = parse_rust(Path::new("demo.rs"), RUST);

        let areas: Vec<&AstNodeData> = all_named(&r, "area");
        assert_eq!(areas.len(), 2, "trait declaration + impl method");
        assert!(areas.iter().any(|n| n.kind.as_deref() == Some("method")));

        let run = node(&r, "run");
        assert!(run.is_public);
        assert!(run.is_async, "`pub async fn run`");
        assert_eq!(run.return_type.as_deref(), Some("i32"));
        assert_eq!(run.signature.as_deref(), Some("pub async fn run() -> i32"));

        assert!(!node(&r, "helper").is_public);
        assert_eq!(node(&r, "helper").kind.as_deref(), Some("function"));
    }

    /// `use` carries the full path and any alias, so an import is queryable
    /// without re-reading the source.
    #[test]
    fn rust_use_carries_path_and_alias() {
        let r = parse_rust(Path::new("demo.rs"), RUST);

        let map = node(&r, "HashMap");
        assert_eq!(map.node_type, "import");
        assert_eq!(map.kind.as_deref(), Some("use"));
        assert_eq!(map.path.as_deref(), Some("std::collections::HashMap"));
        assert!(map.alias.is_none());

        let aliased = node(&r, "fmt_alias");
        assert_eq!(aliased.path.as_deref(), Some("std::fmt"));
        assert_eq!(aliased.alias.as_deref(), Some("fmt_alias"));
    }

    /// Calls and references resolve within the file; a call is not also counted
    /// as a reference, and the callee's own declaration is not a self-edge.
    #[test]
    fn rust_resolves_calls_and_references() {
        let r = parse_rust(Path::new("demo.rs"), RUST);

        assert_eq!(edge_count(&r, "calls", "run", "helper"), Some(2));
        assert_eq!(
            edge_count_between(
                &r,
                "calls",
                idx_containing(&r, "area", "ring_area"),
                idx(&r, "ring_area")
            ),
            Some(1)
        );
        assert_eq!(edge_count(&r, "calls", "ring_area", "ring_helper"), Some(1));

        // `Point { .. }` is a use of the type.
        assert_eq!(edge_count(&r, "references", "run", "Point"), Some(1));
        assert_eq!(
            edge_count(&r, "references", "run", "helper"),
            None,
            "the callee identifier belongs to the call edge, not to references"
        );

        // The only self-edges are an import's own `imports` marker.
        for e in &r.edges {
            if e.edge_type == "imports" {
                continue;
            }
            assert_ne!(e.from_index, e.to_index, "self-edge: {:?}", e.edge_type);
        }
    }
}
