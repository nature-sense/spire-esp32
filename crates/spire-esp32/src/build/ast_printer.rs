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
//! **The measurement surface is test-only.** `roundtrip`, `RoundtripReport`, the
//! `PrintStats` accessors and the helpers they need are `#[cfg(test)]`: they are the
//! prototype's proof harness, not part of what ships. Production reaches only
//! [`pretty_print`] — through `targeted_edit` → `autofix` — which renders a tree back
//! to source and nothing else. The corpus measurements below are therefore reproduced
//! by `cargo test`, not paid for in the running application.
//!
//! **What it is not.** It is not a type checker (tree-sitter has none), and it is not
//! a formatter that re-spaces expressions — deliberately, because a re-spacer is where
//! a "safe" printer quietly becomes an unsafe one. It is also not wired into any edit
//! flow: like `targeted_edit`, it is proof before it is plumbing.

//! **What it measured.** Round-tripping `sen66-reader`'s hub component — `hub.hpp`
//! (143 lines), `hub.cpp` (341), `hub_test.cpp` (530) — reproduces all three with the
//! spine and every comment intact and **no line changed inside any file**: the only
//! difference is that trailing blank lines at end-of-file collapse to one newline (3
//! lines total, across all three). That is the answer the prototype was built to get:
//! on house-style C++, normalization is a no-op, so an edit flow may re-print a file it
//! changed without producing a diff nobody asked for.
//!
//! The first attempt was not that. 80% of lines moved, because the printer indented
//! namespace bodies (this codebase does not), doubled the blank line after every
//! `#include` (a preprocessor node absorbs its own newline), and padded `else if` twice.
//! Those are regression tests now, which is the other thing a prototype is for.
//!
//! **What the corpus measured.** Three files is an anecdote, so the same round-trip runs
//! over whole trees (`survey_tree`, `SPIRE_AST_TREE`): 126 C++ files across
//! `sen66-reader/components` and `idf/components`, 109 of them parseable. Of those, **106
//! re-print byte-identical** and 3 differ only by trailing blank lines at end-of-file.
//! **Zero changed a token. Zero failed the safety gate.** The 17 the printer refused to
//! touch are machine-generated or vendored headers (`hub/generated/*_generated.h`,
//! `flatbuffers/*.h`) with one exception: `ramen.hpp` calls through members written as
//! `operator=(x)` and `operator()(x)`, which `tree-sitter-cpp` cannot parse — a grammar
//! limit, not a printer one.
//!
//! That answers the second of this prototype's two questions — *re-render a tree after one
//! node changed, so the diff is exactly that node* — and the answer is yes: on this
//! codebase printing is a no-op, so an edit flow may re-print the file it touched without
//! producing a diff nobody asked for.
//!
//! **What it does not answer.** *Normalize a whole file to house style* is still open, and
//! [`PrintStats`] is the reason: 70% of named nodes are copied verbatim (every statement
//! is — re-spacing expressions is the thing this printer refuses to do), and 66 copied
//! nodes in 26 of the 109 parseable files hide structure it could have laid out: a `struct`
//! defined inside a field declaration, a lambda's body, a `namespace` under an `#if`. Those
//! are the regions where "normalizing" is a no-op. Closing that means walking inside
//! `preproc_if` and nested type definitions — a different job from rendering an edit
//! faithfully, and not one this prototype has evidence for yet.
//!
//! The corpus also found two bugs the unit tests had not: a templated class lost the `;`
//! that terminates it (the `;` is a child of the `template_declaration`, not of the
//! class), and a bare `{ … }` block used as a statement lost its indentation. Both are
//! regression tests now — which is the argument for measuring over a corpus rather than
//! over the three files that motivated the design.

use std::cell::RefCell;
use std::collections::BTreeMap;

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
    print_with_stats(source).map(|(printed, _)| printed)
}

/// `pretty_print`, plus how the tree was rendered: what the printer understood and laid
/// out by rule, and what it could only copy. That split is the measurement — a printer
/// that copies most of a file is safe but normalizes nothing, and the ratio says which.
fn print_with_stats(source: &str) -> Option<(String, PrintStats)> {
    let tree = parse(source)?;
    if tree.root_node().has_error() {
        return None;
    }
    let printer = Printer {
        src: source.as_bytes(),
        stats: RefCell::new(PrintStats::default()),
    };
    let printed = printer.file(tree.root_node());
    Some((printed, printer.stats.into_inner()))
}

fn parse(source: &str) -> Option<tree_sitter::Tree> {
    let mut parser = tree_sitter::Parser::new();
    parser
        .set_language(&tree_sitter_cpp::LANGUAGE.into())
        .ok()?;
    parser.parse(source, None)
}

/// How a file's tree was rendered: the part the printer understood and laid out, versus
/// the part it reproduced without understanding.
///
/// "Copied" alone would be a misleading headline — every plain statement (`return x;`) is
/// copied by design, because re-spacing expressions is exactly what this printer refuses
/// to do. The number that decides whether whole-file normalization is worth building is
/// [`PrintStats::gaps`]: copied nodes that **hide structure the printer could have laid
/// out** — a class nested in a field declaration, a function inside `extern "C"`, a `#if`
/// guarding a definition. Those are the places where normalization silently stops: safe,
/// but doing nothing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PrintStats {
    /// Nodes rendered by a layout rule. A function and the block that is its body each
    /// count, so this is a count of *decisions*, not of constructs.
    pub structural: usize,
    /// Nodes emitted verbatim because no rule matched their kind.
    pub copied: usize,
    /// Named nodes inside those copied nodes, including themselves.
    pub copied_nodes: usize,
    /// Copied nodes that contained something `unit` could have laid out: a place where
    /// normalization stopped early, rather than one where it was never needed.
    pub gaps: usize,
    /// The shallowest layoutable kind hidden inside a gap — the *reason* normalization
    /// stopped, next to its count.
    pub gap_kinds: BTreeMap<String, usize>,
    /// Named nodes in the whole file, so the ratio has a denominator.
    pub total_nodes: usize,
}

#[cfg(test)]
impl PrintStats {
    /// Copied share of the tree, 0.0–1.0. Includes ordinary statements, which are copied
    /// deliberately, so this is context rather than a score.
    pub fn copied_share(&self) -> f64 {
        if self.total_nodes == 0 {
            return 0.0;
        }
        self.copied_nodes as f64 / self.total_nodes as f64
    }

    /// The `n` most common gap kinds, most common first.
    pub fn top_gap_kinds(&self, n: usize) -> Vec<(&str, usize)> {
        let mut kinds: Vec<(&str, usize)> = self
            .gap_kinds
            .iter()
            .map(|(k, v)| (k.as_str(), *v))
            .collect();
        kinds.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
        kinds.truncate(n);
        kinds
    }

    /// A one-line summary, for a survey report or a test's failure message.
    pub fn summary(&self) -> String {
        let reasons = self
            .top_gap_kinds(3)
            .iter()
            .map(|(kind, count)| format!("{kind}×{count}"))
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "{}/{} named nodes copied ({:.0}%), {} unit(s), {} gap(s){}",
            self.copied_nodes,
            self.total_nodes,
            self.copied_share() * 100.0,
            self.copied,
            self.gaps,
            if reasons.is_empty() {
                String::new()
            } else {
                format!(" [{reasons}]")
            }
        )
    }
}

/// One file's round-trip result: does it still parse, is it still the same program,
/// and how much of the original layout moved?
#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoundtripReport {
    pub original_bytes: usize,
    pub printed_bytes: usize,
    /// The printed text parses with no `ERROR`/`MISSING` node.
    pub printed_parses: bool,
    /// The structural spine — every function, type, namespace and include, in order —
    /// is identical before and after. This is the gate that "normalization" must not
    /// break: a different layout is fine, a different program is not.
    pub spine_preserved: bool,
    pub spine_len: usize,
    /// Comment count before/after. A formatter that eats a comment is not acceptable
    /// regardless of how the code looks.
    pub comments_before: usize,
    pub comments_after: usize,
    /// Comment *payloads* (text with leading indentation removed) are identical, in
    /// order. This allows a comment to move to a new depth without disallowing prose.
    pub comments_preserved: bool,
    /// The token stream is identical: no identifier, literal or operator changed. Stricter
    /// than the spine, which only sees top-level structure — this sees every leaf, so
    /// "moved some whitespace" and "edited the program" cannot be confused.
    pub tokens_preserved: bool,
    /// Line diff between original and printed: lines only in the printed text, lines
    /// only in the original, and lines the LCS kept.
    pub lines_added: usize,
    pub lines_removed: usize,
    pub lines_unchanged: usize,
}

#[cfg(test)]
impl RoundtripReport {
    /// True when the round-trip is *safe*: it parses, the program is unchanged down to
    /// the token stream, and no comment was lost. Layout churn is reported separately
    /// because whether it is acceptable is the question, not the gate.
    pub fn is_safe(&self) -> bool {
        self.printed_parses
            && self.spine_preserved
            && self.comments_preserved
            && self.tokens_preserved
    }

    /// A one-line summary, for a report or a test's failure message.
    pub fn summary(&self) -> String {
        format!(
            "{}→{} B, parse={}, spine={}/{} {}, comments={}/{} {}, tokens={}, lines +{}/-{}/={}",
            self.original_bytes,
            self.printed_bytes,
            self.printed_parses,
            self.spine_len,
            self.spine_len,
            if self.spine_preserved {
                "ok"
            } else {
                "CHANGED"
            },
            self.comments_before,
            self.comments_after,
            if self.comments_preserved {
                "ok"
            } else {
                "LOST"
            },
            if self.tokens_preserved {
                "ok"
            } else {
                "CHANGED"
            },
            self.lines_added,
            self.lines_removed,
            self.lines_unchanged,
        )
    }
}

/// The CST → source renderer.
struct Printer<'a> {
    src: &'a [u8],
    /// Filled in as the tree is walked; `RefCell` because the walk is `&self`.
    stats: RefCell<PrintStats>,
}

impl<'a> Printer<'a> {
    fn text(&self, node: Node<'_>) -> &'a str {
        node.utf8_text(self.src).unwrap_or("")
    }

    /// Record that `node` was reproduced without being understood — and whether that cost
    /// anything: a copied node that hides something the printer *could* have laid out is
    /// a gap where normalization stopped, not a statement it was right to leave alone.
    fn record_opaque(&self, node: Node<'_>) {
        let mut stats = self.stats.borrow_mut();
        stats.copied += 1;
        stats.copied_nodes += 1 + named_below(node);
        if let Some(hidden) = first_unit_kind_below(node) {
            stats.gaps += 1;
            *stats.gap_kinds.entry(hidden).or_default() += 1;
        }
    }

    /// Emit a node by copying its own source text, and count that it was not understood.
    fn opaque(&self, node: Node<'_>, indent: usize) -> String {
        self.record_opaque(node);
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
        self.stats.borrow_mut().total_nodes = 1 + named_below(root);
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
                    // Counted as opaque: a conditional's region is carried through as
                    // text rather than laid out, so this is where normalization stops.
                    self.record_opaque(child);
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
            Some(rendered) => {
                self.stats.borrow_mut().structural += 1;
                rendered
            }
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

/// Round-trip `source` and measure what the printer changed.
///
/// `None` when the input does not parse: there is no tree to lay out, and a printer
/// that guesses at an error tree is the failure mode this is meant to exclude.
#[cfg(test)]
pub fn roundtrip(source: &str) -> Option<RoundtripReport> {
    let printed = pretty_print(source)?;
    let before = spine(source)?;
    let after = spine(&printed)?;
    let comments_before = comments(source)?;
    let comments_after = comments(&printed)?;
    let tokens_preserved = tokens(source)? == tokens(&printed)?;
    let (lines_added, lines_removed, lines_unchanged) = line_diff(source, &printed);

    Some(RoundtripReport {
        original_bytes: source.len(),
        printed_bytes: printed.len(),
        printed_parses: parse(&printed).is_some_and(|tree| !tree.root_node().has_error()),
        spine_preserved: before == after,
        spine_len: before.len(),
        comments_before: comments_before.len(),
        comments_after: comments_after.len(),
        comments_preserved: comments_before == comments_after,
        tokens_preserved,
        lines_added,
        lines_removed,
        lines_unchanged,
    })
}

/// Named nodes in `node`'s subtree, excluding `node` itself.
fn named_below(node: Node<'_>) -> usize {
    (0..node.named_child_count())
        .filter_map(|i| node.named_child(i))
        .map(|child| 1 + named_below(child))
        .sum()
}

/// The kinds `Printer::unit` renders by rule. A copied node that contains one of these is
/// a **gap**: the printer could have laid that part out and did not, because it never
/// looked inside. A copied node that contains none of them is an ordinary statement, which
/// is copied deliberately — expressions are never re-spaced.
fn is_unit_kind(kind: &str) -> bool {
    matches!(
        kind,
        "function_definition"
            | "class_specifier"
            | "struct_specifier"
            | "namespace_definition"
            | "template_declaration"
            | "if_statement"
            | "for_statement"
            | "for_range_loop"
            | "while_statement"
            | "switch_statement"
            | "compound_statement"
            | "declaration_list"
            | "field_declaration_list"
    )
}

/// The shallowest layoutable kind inside `node`, if any — the reason a gap exists.
fn first_unit_kind_below(node: Node<'_>) -> Option<String> {
    for i in 0..node.named_child_count() {
        let Some(child) = node.named_child(i) else {
            continue;
        };
        if is_unit_kind(child.kind()) {
            return Some(child.kind().to_string());
        }
        if let Some(hidden) = first_unit_kind_below(child) {
            return Some(hidden);
        }
    }
    None
}

/// The leaf tokens of `source`, in order: every node with no children, which in
/// tree-sitter is exactly the token stream (comments included, whitespace excluded).
///
/// Two files with equal token lists differ **only in layout**. That is the distinction
/// a printer has to be judged on: re-indenting a file is a layout change and is fine;
/// changing a token is a different program.
#[cfg(test)]
fn tokens(source: &str) -> Option<Vec<String>> {
    let tree = parse(source)?;
    let bytes = source.as_bytes();
    let mut out = Vec::new();
    let mut cursor = tree.root_node().walk();
    loop {
        if cursor.node().child_count() == 0 {
            out.push(cursor.node().utf8_text(bytes).unwrap_or("").to_string());
        } else if cursor.goto_first_child() {
            continue;
        }
        loop {
            if cursor.goto_next_sibling() {
                break;
            }
            if !cursor.goto_parent() {
                return Some(out);
            }
        }
    }
}

/// The structural spine: every function, type, namespace and include, in source
/// order. Two files with the same spine are the same *program* as far as a printer
/// can tell — different layout is exactly what this should allow, and a different
/// program is exactly what it must not.
#[cfg(test)]
fn spine(source: &str) -> Option<Vec<String>> {
    let tree = parse(source)?;
    let mut out = Vec::new();
    collect_spine(tree.root_node(), source.as_bytes(), &mut out);
    Some(out)
}

#[cfg(test)]
fn collect_spine(node: Node<'_>, src: &[u8], out: &mut Vec<String>) {
    match node.kind() {
        "function_definition" => {
            if let Some(name) = declared_name(node, src) {
                out.push(format!("fn {name}"));
            }
        }
        "class_specifier" | "struct_specifier" => {
            if let Some(name) = node.child_by_field_name("name") {
                out.push(format!("type {}", utf8(name, src)));
            }
        }
        "namespace_definition" => {
            let name = node
                .child_by_field_name("name")
                .map(|n| utf8(n, src).to_string())
                .unwrap_or_default();
            out.push(format!("namespace {name}"));
        }
        "preproc_include" => {
            if let Some(path) = node.child_by_field_name("path") {
                out.push(format!("include {}", utf8(path, src)));
            }
        }
        "field_declaration" => {
            // Member-function declarations (`bool init() override;`).
            if let Some(name) = declared_name(node, src) {
                out.push(format!("decl {name}"));
            }
        }
        "declaration" => {
            // Variables and in-class constructor declarations.
            if let Some(name) = declared_name(node, src) {
                out.push(format!("var {name}"));
            }
        }
        _ => {}
    }

    let mut cursor = node.walk();
    if cursor.goto_first_child() {
        loop {
            collect_spine(cursor.node(), src, out);
            if !cursor.goto_next_sibling() {
                break;
            }
        }
    }
}

/// The name a declarator declares, walking through pointer/reference/init/function
/// declarators to the identifier at the bottom.
#[cfg(test)]
fn declared_name(node: Node<'_>, src: &[u8]) -> Option<String> {
    let mut current = node;
    loop {
        current = current.child_by_field_name("declarator")?;
        match current.kind() {
            "identifier"
            | "field_identifier"
            | "qualified_identifier"
            | "type_identifier"
            | "operator_name"
            | "destructor_name" => return Some(utf8(current, src).to_string()),
            _ => {}
        }
    }
}

#[cfg(test)]
fn utf8<'a>(node: Node<'_>, src: &'a [u8]) -> &'a str {
    node.utf8_text(src).unwrap_or("")
}

/// Comment payloads in order, with leading indentation stripped so a comment that
/// merely moved to a new depth still counts as preserved.
#[cfg(test)]
fn comments(source: &str) -> Option<Vec<String>> {
    let tree = parse(source)?;
    let mut out = Vec::new();
    collect_comments(tree.root_node(), source.as_bytes(), &mut out);
    Some(out)
}

#[cfg(test)]
fn collect_comments(node: Node<'_>, src: &[u8], out: &mut Vec<String>) {
    if node.kind() == "comment" {
        let payload = utf8(node, src)
            .lines()
            .map(str::trim)
            .collect::<Vec<_>>()
            .join("\n");
        out.push(payload);
        return;
    }
    let mut cursor = node.walk();
    if cursor.goto_first_child() {
        loop {
            collect_comments(cursor.node(), src, out);
            if !cursor.goto_next_sibling() {
                break;
            }
        }
    }
}

/// Longest-common-subsequence line diff: how many lines were added, removed and kept.
/// Only used for reporting, so a clear O(n·m) implementation beats a clever one.
///
/// The common prefix and suffix are trimmed first. That is not an optimisation detail but
/// a correctness-of-scale one: an identical file collapses to a linear scan instead of
/// allocating an `n × n` table, and the table is then only as large as the changed middle.
/// Without it, round-tripping a 10 000-line vendored file costs 10⁸ cells to report that
/// nothing changed.
#[cfg(test)]
fn line_diff(original: &str, printed: &str) -> (usize, usize, usize) {
    let a: Vec<&str> = original.lines().collect();
    let b: Vec<&str> = printed.lines().collect();
    let prefix = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let max_suffix = a.len().min(b.len()) - prefix;
    let suffix = a
        .iter()
        .rev()
        .zip(b.iter().rev())
        .take(max_suffix)
        .take_while(|(x, y)| x == y)
        .count();
    let (a, b) = (&a[prefix..a.len() - suffix], &b[prefix..b.len() - suffix]);
    let (n, m) = (a.len(), b.len());
    let mut dp = vec![vec![0u32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i][j] = if a[i] == b[j] {
                dp[i + 1][j + 1] + 1
            } else {
                dp[i + 1][j].max(dp[i][j + 1])
            };
        }
    }
    let kept = dp[0][0] as usize + prefix + suffix;
    (m - dp[0][0] as usize, n - dp[0][0] as usize, kept)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A body that is not indented at all comes back canonically indented, and is
    /// still the same program.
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
        let report = roundtrip(source).expect("round-trip");
        assert!(report.is_safe(), "{}", report.summary());
        assert_eq!(report.lines_added, 5);
        assert_eq!(report.lines_removed, 5);
    }

    /// Preprocessor lines and comments are carried through untouched, and the blank
    /// line between them survives.
    #[test]
    fn preserves_preprocessor_and_comments() {
        let source = "#pragma once\n\n// a note about the API\nint f();\n";
        let printed = pretty_print(source).expect("parses");
        assert_eq!(printed, source);
        let report = roundtrip(source).expect("round-trip");
        assert_eq!(report.comments_before, 1);
        assert!(report.comments_preserved, "{}", report.summary());
        assert!(report.spine_preserved, "{}", report.summary());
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
        let report = roundtrip(source).expect("round-trip");
        assert!(report.is_safe(), "{}", report.summary());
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
        let report = roundtrip(source).expect("round-trip");
        assert!(report.is_safe(), "{}", report.summary());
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

    /// The three layout details the first round-trip got wrong, all in one file: the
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
        let report = roundtrip(source).expect("round-trip");
        assert!(report.is_safe(), "{}", report.summary());
        assert_eq!(report.lines_added, 0);
        assert_eq!(report.lines_removed, 0);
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

    /// An enum's `;` is a sibling of the enum, exactly like a class's — the survey found it
    /// rendered on a line of its own, which is legal C++ and ugly C++.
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
        let report = roundtrip(source).expect("round-trip");
        assert!(report.is_safe(), "{}", report.summary());
    }

    /// The three shapes the corpus survey found hiding structure inside a copied node.
    /// Each is safe — the region is copied whole — but each is a place where
    /// "normalization" is a no-op, which is the measurement that matters.
    #[test]
    fn the_gap_kinds_the_survey_found_are_what_they_claim_to_be() {
        // A `namespace` under an `#if`: `preproc_if` owns it, so it is never laid out.
        let hides_a_namespace = "\
#if CONFIG_X
namespace n {
int g;
}
#endif
";
        let (printed, stats) = print_with_stats(hides_a_namespace).expect("parses");
        assert_eq!(printed, hides_a_namespace);
        assert_eq!(
            stats.gap_kinds.get("namespace_definition"),
            Some(&1),
            "{:?}",
            stats.gap_kinds
        );

        // A lambda body sits inside a copied `declaration`, so its interior is not
        // re-indented either.
        let hides_a_lambda = "\
void f() {
    auto g = [](int x) {
        return x + 1;
    };
    g(1);
}
";
        let (printed, stats) = print_with_stats(hides_a_lambda).expect("parses");
        assert_eq!(printed, hides_a_lambda);
        assert_eq!(
            stats.gap_kinds.get("compound_statement"),
            Some(&1),
            "{:?}",
            stats.gap_kinds
        );

        // A type defined inside a field: tree-sitter nests the definition under the field,
        // so the printer sees a `field_declaration`, not a `struct_specifier`.
        let hides_a_type = "\
class Hub {
public:
    struct Uuids {
        std::uint16_t a;
    };

    Uuids uuids;
};
";
        let (printed, stats) = print_with_stats(hides_a_type).expect("parses");
        assert_eq!(printed, hides_a_type);
        assert_eq!(
            stats.gap_kinds.get("struct_specifier"),
            Some(&1),
            "{:?}",
            stats.gap_kinds
        );
    }

    /// A template's terminating `;` belongs to the `template_declaration`, not to the class
    /// it introduces. The survey caught this on a real header: the class rendered as `}` and
    /// the `;` vanished — a token change, so the printed file no longer compiled.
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
        let report = roundtrip(source).expect("round-trip");
        assert!(report.is_safe(), "{}", report.summary());
    }

    /// A bare block used as a statement keeps its depth. The survey found this one: the
    /// block renderer was the only unit that did not carry its own leading pad, so a
    /// `{ … }` inside a `for` body landed at column 0 — a layout-only diff, but a wrong one.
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
        let report = roundtrip(source).expect("round-trip");
        assert!(report.is_safe(), "{}", report.summary());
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
        assert!(roundtrip("int f( {").is_none());
    }

    /// The instrumentation separates what the printer understood from what it only
    /// copied — and an ordinary statement copied as-is is correctly *not* a gap, because
    /// there is nothing to lay out inside `return x > LIMIT ? 1 : 0;`.
    #[test]
    fn stats_count_copies_without_calling_statements_gaps() {
        let source = "\
#include <cstdint>

#define LIMIT 4

int f(int x) {
    return x > LIMIT ? 1 : 0;
}
";
        let (_, stats) = print_with_stats(source).expect("parses");
        // `#include`, `#define` and the `return` statement are the copied units.
        assert_eq!(stats.copied, 3, "{}", stats.summary());
        assert_eq!(stats.gaps, 0, "{}", stats.summary());
        // The function and its body were laid out by rule, not copied.
        assert!(stats.structural >= 2, "{}", stats.summary());
        assert!(stats.total_nodes > 0);
        assert!(stats.copied_share() < 0.75, "{}", stats.summary());
    }

    /// A conditional region is copied whole. Guarding *declarations* costs nothing — a
    /// declaration has no layout — but guarding a *definition* is a real gap: `preproc_if`
    /// owns the nodes inside it, so the printer never lays them out.
    #[test]
    fn a_definition_hidden_in_a_conditional_is_a_gap() {
        let declarations_only = "\
#if CONFIG_X
int g;
#endif

int f() {
    return 0;
}
";
        let (printed, stats) = print_with_stats(declarations_only).expect("parses");
        assert_eq!(printed, declarations_only);
        assert_eq!(stats.gaps, 0, "{}", stats.summary());

        let hides_a_function = "\
#if CONFIG_X
int g() {
    return 0;
}
#endif
";
        let (printed, stats) = print_with_stats(hides_a_function).expect("parses");
        assert_eq!(printed, hides_a_function);
        assert_eq!(stats.gaps, 1, "{}", stats.summary());
        assert_eq!(
            stats.gap_kinds.get("function_definition"),
            Some(&1),
            "{:?}",
            stats.gap_kinds
        );
    }

    /// `line_diff` trims the unchanged head and tail first, so an identical file costs a
    /// linear scan and a file that only lost trailing blank lines reports exactly those.
    #[test]
    fn line_diff_trims_the_unchanged_ends() {
        let same = "int f() {\n    return 1;\n}\n";
        assert_eq!(line_diff(same, same), (0, 0, 3));

        let with_blank_tail = "int f() {\n    return 1;\n}\n\n\n";
        assert_eq!(line_diff(with_blank_tail, same), (0, 2, 3));
    }

    /// `tokens` is the gate that tells "moved whitespace" from "changed the program".
    #[test]
    fn tokens_ignore_layout_but_see_a_real_change() {
        let tidy = "int f() {\n    return 1;\n}\n";
        let scruffy = "int f()\n{\nreturn    1;\n}\n";
        assert_eq!(tokens(tidy), tokens(scruffy));

        let edited = "int f() {\n    return 2;\n}\n";
        assert_ne!(tokens(tidy), tokens(edited));
    }

    /// What a round-trip actually did to a file, in the only three ways that matter:
    /// nothing, layout, or the program itself.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Verdict {
        /// Byte-identical output.
        Identical,
        /// Only trailing blank lines at EOF collapsed — the printer's one intentional
        /// normalization, and the only difference the hub files show.
        EofOnly,
        /// Whitespace moved, tokens did not: the file was re-indented.
        LayoutOnly,
        /// A token changed. For this printer that is a bug, never a style choice.
        ContentChanged,
    }

    impl Verdict {
        fn label(self) -> &'static str {
            match self {
                Verdict::Identical => "identical",
                Verdict::EofOnly => "eof-only",
                Verdict::LayoutOnly => "layout-only",
                Verdict::ContentChanged => "CONTENT-CHANGED",
            }
        }
    }

    fn verdict(original: &str, printed: &str) -> Verdict {
        if original == printed {
            return Verdict::Identical;
        }
        if original.trim_end_matches('\n') == printed.trim_end_matches('\n') {
            return Verdict::EofOnly;
        }
        match (tokens(original), tokens(printed)) {
            (Some(before), Some(after)) if before == after => Verdict::LayoutOnly,
            _ => Verdict::ContentChanged,
        }
    }

    fn is_cpp(path: &std::path::Path) -> bool {
        matches!(
            path.extension().and_then(|e| e.to_str()),
            Some("h" | "hpp" | "hh" | "hxx" | "c" | "cpp" | "cc" | "cxx" | "ipp" | "inl")
        )
    }

    /// Directories that are not code this crate edits: CMake/IDF build output (wherever it
    /// lives — `build`, `build2`, `build_test`), vendored third-party libraries, and package
    /// caches. Skipped directories are *counted*, never silently dropped, so the report says
    /// what it did not look at.
    fn skipped_dir(name: &str) -> bool {
        name.starts_with("build")
            || matches!(
                name,
                ".git" | "node_modules" | "managed_components" | "third_party" | "vendor" | "lvgl"
            )
    }

    /// Survey a whole tree of real C++: round-trip every file, classify what changed, and
    /// sum the opaque share. This is the measurement that decides whether whole-file
    /// normalization is worth building, so it asserts only on the thing that must never
    /// happen (a changed token) and reports everything else.
    ///
    /// ```text
    /// SPIRE_AST_TREE=/path/to/components cargo test -p spire-esp32 ast_printer \
    ///     -- --ignored --nocapture
    /// ```
    #[test]
    #[ignore = "walks a directory outside this repo; set SPIRE_AST_TREE"]
    fn survey_tree() {
        let Ok(root) = std::env::var("SPIRE_AST_TREE") else {
            return;
        };
        let (mut identical, mut eof_only, mut layout_only, mut content_changed) = (0, 0, 0, 0);
        let (mut structural, mut copied, mut total) = (0usize, 0usize, 0usize);
        let (mut gaps, mut files_with_gaps) = (0usize, 0usize);
        let mut gap_kinds: BTreeMap<String, usize> = BTreeMap::new();
        let mut unparseable: Vec<String> = Vec::new();
        let mut unsafe_files: Vec<String> = Vec::new();
        let mut changed: Vec<(String, &'static str)> = Vec::new();
        let mut skipped = 0usize;
        let mut files = 0usize;

        for entry in walkdir::WalkDir::new(&root).sort_by_file_name() {
            let Ok(entry) = entry else { continue };
            if !entry.file_type().is_file() || !is_cpp(entry.path()) {
                continue;
            }
            let excluded = entry
                .path()
                .components()
                .filter_map(|c| c.as_os_str().to_str())
                .any(skipped_dir);
            if excluded {
                skipped += 1;
                continue;
            }
            files += 1;
            let Ok(source) = std::fs::read_to_string(entry.path()) else {
                continue;
            };
            let Some((printed, stats)) = print_with_stats(&source) else {
                unparseable.push(entry.path().display().to_string());
                continue;
            };
            let file_verdict = verdict(&source, &printed);
            match file_verdict {
                Verdict::Identical => identical += 1,
                Verdict::EofOnly => eof_only += 1,
                Verdict::LayoutOnly => layout_only += 1,
                Verdict::ContentChanged => content_changed += 1,
            }
            if file_verdict != Verdict::Identical {
                changed.push((
                    entry
                        .path()
                        .strip_prefix(&root)
                        .unwrap_or(entry.path())
                        .display()
                        .to_string(),
                    file_verdict.label(),
                ));
            }
            structural += stats.structural;
            copied += stats.copied_nodes;
            total += stats.total_nodes;
            gaps += stats.gaps;
            if stats.gaps > 0 {
                files_with_gaps += 1;
            }
            for (kind, count) in &stats.gap_kinds {
                *gap_kinds.entry(kind.clone()).or_default() += count;
            }
            let report = roundtrip(&source).expect("round-trip");
            if !report.is_safe() {
                unsafe_files.push(format!("{}: {}", entry.path().display(), report.summary()));
            }
        }

        let share = if total == 0 {
            0.0
        } else {
            copied as f64 / total as f64 * 100.0
        };
        let mut kinds: Vec<(&str, usize)> =
            gap_kinds.iter().map(|(k, v)| (k.as_str(), *v)).collect();
        kinds.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
        kinds.truncate(10);
        let kinds = kinds
            .iter()
            .map(|(k, n)| format!("{k}×{n}"))
            .collect::<Vec<_>>()
            .join(", ");

        println!("=== AST printer survey: {root}");
        println!("  files              {files}   (skipped {skipped} in build/vendor dirs)");
        println!("  identical          {identical}");
        println!("  eof-only           {eof_only}   (trailing blank lines at EOF collapsed)");
        println!("  layout-only        {layout_only}");
        println!("  CONTENT-CHANGED    {content_changed}");
        println!(
            "  unparseable        {}   (refused: no error-free tree)",
            unparseable.len()
        );
        println!("  unsafe             {}", unsafe_files.len());
        println!("  copied nodes       {copied}/{total} ({share:.1}%)   structural decisions: {structural}");
        println!("  gaps               {gaps} in {files_with_gaps}/{files} file(s)");
        println!("  top gap kinds      {kinds}");
        for (path, label) in changed.iter().take(30) {
            println!("    {label}: {path}");
        }
        for path in unparseable.iter().take(20) {
            println!("    unparseable: {path}");
        }
        for line in &unsafe_files {
            println!("    UNSAFE: {line}");
        }

        assert_eq!(
            content_changed, 0,
            "the printer changed a token in {content_changed} file(s)"
        );
        assert!(
            unsafe_files.is_empty(),
            "{} file(s) failed the safety gate",
            unsafe_files.len()
        );
    }

    /// Round-trip an explicit list of real files. Ignored by default because it reads
    /// paths outside this repo. Set `SPIRE_AST_FILES` to a colon-separated list; set
    /// `SPIRE_AST_OUT` to a directory to also write each printed file there for `diff -u`.
    #[test]
    #[ignore = "reads files outside this repo; set SPIRE_AST_FILES"]
    fn roundtrip_real_files() {
        let Ok(list) = std::env::var("SPIRE_AST_FILES") else {
            return;
        };
        for path in list.split(':').filter(|p| !p.is_empty()) {
            let source = std::fs::read_to_string(path).expect("read");
            let printed = pretty_print(&source).expect("parses");
            let report = roundtrip(&source).expect("round-trip");
            println!(
                "{path}\n  {}\n  {}",
                verdict(&source, &printed).label(),
                report.summary()
            );
            if let Ok(dir) = std::env::var("SPIRE_AST_OUT") {
                let name = std::path::Path::new(path)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("printed.cpp");
                std::fs::write(std::path::Path::new(&dir).join(name), &printed).expect("write");
            }
            assert!(report.is_safe(), "{path}: {}", report.summary());
        }
    }
}
