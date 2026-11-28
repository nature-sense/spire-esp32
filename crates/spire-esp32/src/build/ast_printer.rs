// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! AST printer (prototype): render a C++ file's **concrete syntax tree** back to
//! source in a canonical layout.
//!
//! **Why this exists.** Every autonomous edit flow in this crate asks the model to
//! re-emit a **whole file**, so output tokens scale with file size — and once the
//! request has a fixed deadline, that turns into a hard floor on tokens/second below
//! which a better model simply loses. The alternative the design already reaches for
//! (`targeted_edit`) is to change one node. Both alternatives need the same missing
//! piece: a way to turn a tree back into source. This module is that piece, as a
//! prototype, so "what would normalization change?" is a **measured diff** rather
//! than a guess.
//!
//! **What it is.** A printer over `tree-sitter-cpp`'s CST. Container nodes
//! (`translation_unit`, `namespace`/class/struct bodies, `compound_statement`) are
//! laid out structurally; a statement's own text is reproduced **verbatim**, only
//! re-indented to its structural depth. That combination is deliberate:
//!
//!   * **Nothing is lost by construction.** A node the printer does not understand is
//!     emitted verbatim, so the worst case is "same code, same layout" — never a
//!     dropped construct, a lost comment, or a re-spaced expression.
//!   * **The only thing it changes is layout.** Indentation is recomputed from depth,
//!     braces are placed on the line the original put them on, and blank lines between
//!     items are preserved. Comments and preprocessor directives are carried through
//!     as text, never reconstructed.
//!
//! That makes the round-trip a fair test of normalization: the diff it reports is
//! exactly the house style versus the printer's style, with no token-level noise from
//! a pretty-printer inventing spacing.
//!
//! **What it is not.** It is not a type checker (tree-sitter has none), and it is not
//! a formatter that re-spaces expressions — deliberately, because a re-spacer is where
//! a "safe" printer quietly becomes an unsafe one.
//!
//! On the house-style C++ this crate edits, printing is effectively a no-op: structure
//! is laid out and statements are copied verbatim, so re-printing a file it did not
//! change produces no diff nobody asked for. Production reaches only [`pretty_print`] —
//! through `targeted_edit` → `autofix` — which renders a tree back to source and
//! nothing else.

use tree_sitter::Node;

/// Canonical indentation width. The crate's C++ is four spaces, so the prototype's
/// style starts from the house style rather than an arbitrary one.
const INDENT_WIDTH: usize = 4;

/// Parse and print a C++ translation unit, or `None` if it does not parse.
///
/// A file that already has syntax errors is refused rather than "fixed" by printing:
/// an error tree has no reliable structure to lay out, and a printer that guesses is
/// the one failure mode this prototype is trying to rule out.
pub fn pretty_print(source: &str) -> Option<String> {
    let tree = parse(source)?;
    if tree.root_node().has_error() {
        return None;
    }
    let printer = Printer {
        src: source.as_bytes(),
    };
    Some(printer.file(tree.root_node()))
}

fn parse(source: &str) -> Option<tree_sitter::Tree> {
    let mut parser = tree_sitter::Parser::new();
    parser
        .set_language(&tree_sitter_cpp::LANGUAGE.into())
        .ok()?;
    parser.parse(source, None)
}

/// The CST → source renderer.
struct Printer<'a> {
    src: &'a [u8],
}

impl<'a> Printer<'a> {
    fn text(&self, node: Node<'_>) -> &'a str {
        node.utf8_text(self.src).unwrap_or("")
    }

    /// Emit a node by copying its own source text verbatim. A node the printer does not
    /// understand is reproduced, never dropped — the worst case is "same code, same
    /// layout", not a lost construct.
    fn opaque(&self, node: Node<'_>, indent: usize) -> String {
        self.verbatim(node, indent)
    }

    /// Where a node's content ends, ignoring trailing whitespace. For every node but a
    /// preprocessor directive this is `end_byte`; those absorb the line break that ends
    /// them, so their `end_byte` is one newline *after* their content.
    fn content_end(&self, node: Node<'_>) -> usize {
        let mut end = node.end_byte();
        while end > node.start_byte() && matches!(self.src[end - 1], b' ' | b'\t' | b'\r' | b'\n') {
            end -= 1;
        }
        end
    }

    /// The whole file: top-level items one per line, with the blank lines the original
    /// had between them. A trailing newline, because a source file ends with one.
    fn file(&self, root: Node<'_>) -> String {
        let mut out = self.items(root, 0, false);
        out.push('\n');
        out
    }

    /// Re-indent a node's own source text: the first line at `indent`, every
    /// continuation line shifted by the same amount it was offset from the node's
    /// original first column. This keeps a multi-line signature or a wrapped call
    /// aligned *relative to itself* instead of flattened onto one line.
    fn verbatim(&self, node: Node<'_>, indent: usize) -> String {
        self.reindent(self.text(node), node.start_position().column, indent)
    }

    /// `verbatim`, from a byte range: a function's signature ends where its body
    /// begins, which is not itself a node boundary.
    fn verbatim_span(&self, start: usize, end: usize, start_col: usize, indent: usize) -> String {
        let text = std::str::from_utf8(&self.src[start..end]).unwrap_or("");
        self.reindent(text, start_col, indent)
    }

    fn reindent(&self, text: &str, start_col: usize, indent: usize) -> String {
        let pad = " ".repeat(indent);
        let mut out = String::new();
        for (i, line) in text.split('\n').enumerate() {
            if i > 0 {
                out.push('\n');
            }
            if line.trim().is_empty() {
                continue;
            }
            out.push_str(&pad);
            if i == 0 {
                out.push_str(line.trim_end());
            } else {
                out.push_str(strip_leading(line, start_col).trim_end());
            }
        }
        out
    }

    /// A container's interior — everything between its braces — at `item_indent`.
    ///
    /// Children are visited in order. The container's own `{`/`}` are skipped (the
    /// caller emits them), an `access_specifier` absorbs its following `:`, a `;` that
    /// closes a class/struct *definition* is attached to the rendered `}` (in
    /// tree-sitter that terminator is a sibling of the specifier, not part of it), and
    /// a `// note` on the same line as the item before it stays on that line.
    ///
    /// `allow_leading_blank` lets a block keep the blank line right after its `{`; the
    /// file as a whole must not — a blank line at the top of a file is just noise.
    fn items(&self, parent: Node<'_>, item_indent: usize, allow_leading_blank: bool) -> String {
        let mut out = String::new();
        let mut started = false;
        let mut prev_end: Option<usize> = None;
        let mut prev_was_type_definition = false;
        let mut expect_access_colon = false;

        let mut cursor = parent.walk();
        if cursor.goto_first_child() {
            loop {
                let child = cursor.node();
                let kind = child.kind();

                if kind == "{" || kind == "}" {
                    prev_end = Some(child.end_byte());
                    if !cursor.goto_next_sibling() {
                        break;
                    }
                    continue;
                }

                if expect_access_colon && kind == ":" {
                    expect_access_colon = false;
                    prev_end = Some(child.end_byte());
                    if !cursor.goto_next_sibling() {
                        break;
                    }
                    continue;
                }

                if kind == ";" && prev_was_type_definition {
                    out.push(';');
                    prev_was_type_definition = false;
                    prev_end = Some(child.end_byte());
                    if !cursor.goto_next_sibling() {
                        break;
                    }
                    continue;
                }

                // A `// note` on the same line as the item before it (`}  // namespace
                // hub`) stays there, with the source's own spacing.
                if kind == "comment" && started {
                    if let Some(prev) = prev_end {
                        let gap = &self.src[prev..child.start_byte()];
                        if !gap.contains(&b'\n') && self.text(child).starts_with("//") {
                            out.push_str(std::str::from_utf8(gap).unwrap_or(" "));
                            out.push_str(self.text(child).trim_end());
                            prev_end = Some(self.content_end(child));
                            if !cursor.goto_next_sibling() {
                                break;
                            }
                            continue;
                        }
                    }
                }

                // Keep the blank lines the original had, exactly: this printer normalizes
                // depth, not vertical rhythm, and a collapsed blank line is a diff line
                // nobody asked for.
                let blank_lines = prev_end.map_or(0, |prev| {
                    self.src[prev..child.start_byte()]
                        .iter()
                        .filter(|&&b| b == b'\n')
                        .count()
                        .saturating_sub(1)
                });
                if started {
                    out.push('\n');
                    for _ in 0..blank_lines {
                        out.push('\n');
                    }
                } else if allow_leading_blank {
                    for _ in 0..blank_lines {
                        out.push('\n');
                    }
                }

                let rendered = if kind == "access_specifier" {
                    expect_access_colon = true;
                    // Access specifiers sit at the *class* indent, not one level in —
                    // that is the house style (`class Hub … {\npublic:`), and it is the
                    // one place the printer's depth and the source's depth differ.
                    let at = item_indent.saturating_sub(INDENT_WIDTH);
                    format!("{}{}:", " ".repeat(at), self.text(child))
                } else if kind.starts_with("preproc_") {
                    // Preprocessor directives stay at column 0, as the house style has
                    // them. `trim_end` because the node absorbs its own line break.
                    self.text(child).trim_end().to_string()
                } else if kind == "comment" {
                    self.verbatim(child, item_indent)
                } else {
                    self.unit(child, item_indent)
                };

                // A definition's terminating `;` is a sibling of the definition in this
                // grammar (for a `template`, sometimes a child of the template instead —
                // hence `trailing_text` too). Either way it is attached to the rendered
                // `}` rather than emitting it as an item of its own.
                prev_was_type_definition = matches!(
                    kind,
                    "class_specifier"
                        | "struct_specifier"
                        | "union_specifier"
                        | "enum_specifier"
                        | "template_declaration"
                );
                out.push_str(&rendered);
                started = true;
                // `content_end`, not `end_byte`: a preprocessor node absorbs its own
                // trailing newline, and measuring the gap from there would swallow the
                // blank line that follows it.
                prev_end = Some(self.content_end(child));

                if !cursor.goto_next_sibling() {
                    break;
                }
            }
        }
        out
    }

    /// One statement/declaration in a container, at `indent`.
    fn unit(&self, node: Node<'_>, indent: usize) -> String {
        let by_rule = match node.kind() {
            "function_definition" => Some(self.function(node, indent)),
            "class_specifier" | "struct_specifier" => Some(self.header_and_body(node, indent)),
            "namespace_definition" => Some(self.namespace(node, indent)),
            "template_declaration" => Some(self.template(node, indent)),
            "if_statement" => Some(self.if_statement(node, indent)),
            "for_statement" | "for_range_loop" | "while_statement" | "switch_statement" => {
                Some(self.header_and_body(node, indent))
            }
            "compound_statement" | "declaration_list" | "field_declaration_list" => {
                Some(self.block(node, indent))
            }
            _ => None,
        };
        match by_rule {
            Some(rendered) => rendered,
            None => self.opaque(node, indent),
        }
    }

    /// A `{ … }` block. Like every other unit this carries its own leading pad, so a bare
    /// block used as a statement (`for (…) {\n    {\n        …\n    }\n}`) lands at the right
    /// depth; callers that put a body on the header's line strip the pad back off with
    /// [`Printer::inline_unit`].
    fn block(&self, node: Node<'_>, indent: usize) -> String {
        let pad = " ".repeat(indent);
        // A body written on one line — `void stop() override { fake_.stop(); }` — stays
        // on one line. Expanding it would be a layout decision the printer has no
        // business making, and the test doubles in this repo rely on the compact form.
        if node.start_position().row == node.end_position().row {
            return format!("{pad}{}", self.text(node));
        }
        let inner = self.items(node, indent + INDENT_WIDTH, true);
        if inner.is_empty() {
            format!("{pad}{{}}")
        } else {
            let blanks = "\n".repeat(self.blank_lines_before_close(node));
            format!("{pad}{{\n{inner}{blanks}\n{pad}}}")
        }
    }

    /// How many blank lines the source has between the last item of `parent` and its
    /// closing `}`. That trailing space is deliberate vertical spacing (it keeps `}` from
    /// crowding the last statement), so it is reproduced exactly rather than normalized.
    fn blank_lines_before_close(&self, parent: Node<'_>) -> usize {
        let count = parent.child_count();
        let Some(close) = parent.child(count.saturating_sub(1)) else {
            return 0;
        };
        if close.kind() != "}" {
            return 0;
        }
        let mut prev = None;
        for i in 0..count.saturating_sub(1) {
            if let Some(child) = parent.child(i) {
                if child.kind() != "{" {
                    prev = Some(child);
                }
            }
        }
        let Some(prev) = prev else {
            return 0;
        };
        let start = self.content_end(prev);
        self.src[start..close.start_byte()]
            .iter()
            .filter(|&&b| b == b'\n')
            .count()
            .saturating_sub(1)
    }

    fn function(&self, node: Node<'_>, indent: usize) -> String {
        match node.child_by_field_name("body") {
            Some(body) => {
                let header = self.verbatim_span(
                    node.start_byte(),
                    body.start_byte(),
                    node.start_position().column,
                    indent,
                );
                format!("{} {}", header.trim_end(), self.inline_unit(body, indent))
            }
            // `= delete;` / `= default;`: the clause ends the definition, there is no body.
            None => self.opaque(node, indent),
        }
    }

    /// A namespace is the one block whose contents are **not** indented here: the house
    /// style puts them at the same depth as `namespace` itself (`namespace hub {\n\nvoid
    /// init() {`). Indenting them would re-indent nearly every line of every header —
    /// exactly the churn a normalization pass must not introduce.
    fn namespace(&self, node: Node<'_>, indent: usize) -> String {
        let Some(body) = node.child_by_field_name("body") else {
            return self.opaque(node, indent);
        };
        let header = self.verbatim_span(
            node.start_byte(),
            body.start_byte(),
            node.start_position().column,
            indent,
        );
        let inner = self.items(body, indent, true);
        if inner.is_empty() {
            format!("{} {{}}", header.trim_end())
        } else {
            let blanks = "\n".repeat(self.blank_lines_before_close(body));
            format!(
                "{} {{\n{inner}{blanks}\n{}}}",
                header.trim_end(),
                " ".repeat(indent)
            )
        }
    }

    fn header_and_body(&self, node: Node<'_>, indent: usize) -> String {
        match node.child_by_field_name("body") {
            Some(body) => self.header_with(node, body, indent),
            None => self.opaque(node, indent),
        }
    }

    /// `<header text> <body>`: the header is everything before the body, printed as it
    /// stands; the body is laid out by `unit` (a block, usually), with its leading pad
    /// removed because it continues this line.
    fn header_with(&self, node: Node<'_>, body: Node<'_>, indent: usize) -> String {
        let header = self.verbatim_span(
            node.start_byte(),
            body.start_byte(),
            node.start_position().column,
            indent,
        );
        format!(
            "{} {}{}",
            header.trim_end(),
            self.inline_unit(body, indent),
            self.trailing_text(node, body, indent)
                .as_deref()
                .unwrap_or("")
        )
    }

    fn template(&self, node: Node<'_>, indent: usize) -> String {
        let inner = node
            .named_child_count()
            .checked_sub(1)
            .and_then(|last| node.named_child(last));
        match inner {
            Some(inner) => {
                // `template <...>` on its own line, then the declaration it heads.
                let header = self.verbatim_span(
                    node.start_byte(),
                    inner.start_byte(),
                    node.start_position().column,
                    indent,
                );
                let tail = self.trailing_text(node, inner, indent);
                format!(
                    "{}\n{}{}",
                    header.trim_end(),
                    self.unit(inner, indent),
                    tail.as_deref().unwrap_or("")
                )
            }
            None => self.opaque(node, indent),
        }
    }

    /// Text between the end of `inner` and the end of `node`, when the grammar put
    /// something there. A `template` declaration's terminating `;` is a child of the
    /// *declaration*, not of the class it introduces, so the class renders as `}` and the
    /// `;` has to be carried across or the file stops compiling.
    fn trailing_text(&self, node: Node<'_>, inner: Node<'_>, indent: usize) -> Option<String> {
        let end = self.content_end(node);
        if end <= inner.end_byte() {
            return None;
        }
        let text = self.verbatim_span(inner.end_byte(), end, inner.end_position().column, indent);
        if text.trim().is_empty() {
            None
        } else {
            Some(text)
        }
    }

    fn if_statement(&self, node: Node<'_>, indent: usize) -> String {
        let Some(consequence) = node.child_by_field_name("consequence") else {
            return self.opaque(node, indent);
        };
        let header = self.verbatim_span(
            node.start_byte(),
            consequence.start_byte(),
            node.start_position().column,
            indent,
        );
        let mut out = format!(
            "{} {}",
            header.trim_end(),
            self.inline_unit(consequence, indent)
        );
        // `else_clause` is `else` followed by the alternative statement.
        if let Some(alternative) = node.child_by_field_name("alternative") {
            if let Some(statement) = alternative.named_child(0) {
                out.push_str(" else ");
                out.push_str(&self.inline_unit(statement, indent));
            }
        }
        out
    }

    /// A unit rendered to *continue the current line*: its first line loses the pad that
    /// `unit` adds, because the enclosing text already supplies it. This is what keeps
    /// `} else if (...)` from turning into `} else             if (...)`.
    fn inline_unit(&self, node: Node<'_>, indent: usize) -> String {
        let pad = " ".repeat(indent);
        let rendered = self.unit(node, indent);
        rendered.strip_prefix(&pad).unwrap_or(&rendered).to_string()
    }
}

/// Remove up to `n` columns of leading whitespace (a tab counts as [`INDENT_WIDTH`]),
/// returning the remainder of the line. This moves a continuation line from its old
/// depth to a new one without disturbing its alignment relative to its first line.
fn strip_leading(line: &str, n: usize) -> &str {
    let mut removed = 0usize;
    for (i, ch) in line.char_indices() {
        if removed >= n {
            return &line[i..];
        }
        match ch {
            ' ' => removed += 1,
            '\t' => removed += INDENT_WIDTH,
            _ => return &line[i..],
        }
    }
    ""
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A body that is not indented at all comes back canonically indented.
    #[test]
    fn reflows_a_badly_indented_body() {
        let source = "int f(int x) {\nif (x) {\nreturn 1;\n} else {\nreturn 2;\n}\n}\n";
        let printed = pretty_print(source).expect("parses");
        let expected = "\
int f(int x) {
    if (x) {
        return 1;
    } else {
        return 2;
    }
}
";
        assert_eq!(printed, expected);
    }

    /// Preprocessor lines and comments are carried through untouched, and the blank
    /// line between them survives.
    #[test]
    fn preserves_preprocessor_and_comments() {
        let source = "#pragma once\n\n// a note about the API\nint f();\n";
        let printed = pretty_print(source).expect("parses");
        assert_eq!(printed, source);
    }

    /// `public:` sits at the class indent, members one level in, and a deleted copy
    /// constructor is a `function_definition` with no body — it must not be dropped.
    #[test]
    fn keeps_a_class_layout_and_a_deleted_copy_constructor() {
        let source = "\
class A final : public B {
public:
    A(const A&) = delete;

    bool init() override;
private:
    int x_ = 0;
};
";
        let printed = pretty_print(source).expect("parses");
        assert_eq!(printed, source);
    }

    /// A namespace containing a nested struct definition and a template definition:
    /// namespace contents stay at the namespace's own indent, the `;` that closes
    /// `struct` is a *sibling* of the specifier, and `template <...>` heads the
    /// declaration after it.
    #[test]
    fn keeps_a_nested_struct_and_a_template_definition() {
        let source = "\
namespace n {
struct Uuids {
    int a;
};

template <typename Done>
bool wait_for(Done done) {
    return done();
}
}
";
        let printed = pretty_print(source).expect("parses");
        assert_eq!(printed, source);
    }

    /// `case` labels sit one level inside the switch, and an inline `switch` keeps its
    /// single-line cases.
    #[test]
    fn keeps_loop_and_switch_layout() {
        let source = "\
void f() {
    switch (i) {
        case 0: break;
        default: break;
    }
}
";
        let printed = pretty_print(source).expect("parses");
        assert_eq!(printed, source);
    }

    /// The three layout details the first attempt got wrong, all in one file: the
    /// blank line right after `{`, `else if` kept on one line, a trailing `}  // note`,
    /// and the blank line before a closing `}`.
    #[test]
    fn keeps_blank_lines_else_if_and_trailing_comment() {
        let source = "\
namespace n {
struct S {
    int a;
};

int f(int x) {
    if (x) {
        return 1;
    } else if (x > 1) {
        return 2;
    }
}

}  // namespace n
";
        let printed = pretty_print(source).expect("parses");
        assert_eq!(printed, source);
    }

    /// Blank lines are reproduced exactly rather than collapsed to one: a run of two blank
    /// lines between two groups of members is the author's layout, and overriding it would
    /// put a diff line in every such file for no gain.
    #[test]
    fn keeps_runs_of_blank_lines() {
        let source = "\
namespace n {

int a = 1;


int b = 2;

}
";
        let printed = pretty_print(source).expect("parses");
        assert_eq!(printed, source);
    }

    /// An enum's `;` is a sibling of the enum, exactly like a class's — it must not be
    /// rendered on a line of its own.
    #[test]
    fn keeps_the_semicolon_after_an_enum() {
        let source = "\
enum class Mode {
    A,  ///< first
    B,
};

enum Plain { C, D };
";
        let printed = pretty_print(source).expect("parses");
        assert_eq!(printed, source);
    }

    /// A template's terminating `;` belongs to the `template_declaration`, not to the class
    /// it introduces. On a real header the class rendered as `}` and the `;` vanished — a
    /// token change, so the printed file no longer compiled.
    #[test]
    fn keeps_the_semicolon_after_a_templated_class() {
        let source = "\
template <typename T>
class Holder {
public:
    T& get() { return value_; }

private:
    friend class Access;

    T value_{};
};
";
        let printed = pretty_print(source).expect("parses");
        assert_eq!(printed, source);
    }

    /// A bare block used as a statement keeps its depth: the block renderer carries its own
    /// leading pad, so a `{ … }` inside a `for` body does not land at column 0.
    #[test]
    fn keeps_the_indent_of_a_bare_block() {
        let source = "\
bool wait(std::size_t count) {
    for (int i = 0; i < 2000; ++i) {
        {
            const std::lock_guard<std::mutex> lock{g_mutex};
            if (g_log.size() >= count) {
                return true;
            }
        }
        sleep_for(1);
    }
    return false;
}
";
        let printed = pretty_print(source).expect("parses");
        assert_eq!(printed, source);
    }

    /// A body the author wrote on one line stays on one line.
    #[test]
    fn keeps_a_one_line_body() {
        let source = "\
struct T {
    void stop() override { fake_.stop(); }
};
";
        let printed = pretty_print(source).expect("parses");
        assert_eq!(printed, source);
    }

    /// A file that does not parse is refused rather than printed from an error tree.
    #[test]
    fn refuses_a_file_that_does_not_parse() {
        assert!(pretty_print("int f( {").is_none());
    }
}
