// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! Dev harness: dump the tree-sitter C++ CST of a file — kinds, byte spans, field names.
//!
//! Usage:
//!   cargo run -p spire-esp32 --example ast_dump -- <file.cpp|file.hpp>
//!
//! **Why this exists.** The AST printer (`build::ast_printer`) has to emit a node in a
//! canonical layout, which means it must agree with the grammar about *which* fields carry
//! the parts of a declaration (`declarator`, `name`, `body`, `parameters`, `type`). Guessing
//! those field names from C++ intuition is how a printer writes a member's body twice or
//! drops a brace. This prints the real tree the parser produces, so the printer is written
//! against the grammar rather than a recollection of it.
//!
//! The preview column shows the node's own source text collapsed to one line, so a glance
//! says whether a node is what its kind claims.

use std::process::ExitCode;

use tree_sitter::Node;

fn preview(node: Node<'_>, src: &[u8]) -> String {
    let text = node.utf8_text(src).unwrap_or("");
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out: String = collapsed.chars().take(48).collect();
    if collapsed.chars().count() > 48 {
        out.push('…');
    }
    out
}

fn dump(node: Node<'_>, src: &[u8], depth: usize, field: Option<&str>) {
    let indent = "  ".repeat(depth);
    let named = if node.is_named() { "" } else { " anon" };
    let field = field.map(|f| format!(" {f}:")).unwrap_or_default();
    let error = if node.is_error() || node.is_missing() {
        " ERROR"
    } else {
        ""
    };
    println!(
        "{indent}{field} {} [{}-{}]{named}{error} {}",
        node.kind(),
        node.start_byte(),
        node.end_byte(),
        preview(node, src),
    );

    let mut cursor = node.walk();
    if cursor.goto_first_child() {
        loop {
            dump(cursor.node(), src, depth + 1, cursor.field_name());
            if !cursor.goto_next_sibling() {
                break;
            }
        }
    }
}

fn main() -> ExitCode {
    let Some(path) = std::env::args().nth(1) else {
        eprintln!("usage: ast_dump <file>");
        return ExitCode::FAILURE;
    };
    let Ok(source) = std::fs::read_to_string(&path) else {
        eprintln!("cannot read {path}");
        return ExitCode::FAILURE;
    };

    let mut parser = tree_sitter::Parser::new();
    if parser
        .set_language(&tree_sitter_cpp::LANGUAGE.into())
        .is_err()
    {
        eprintln!("cannot load tree-sitter-cpp");
        return ExitCode::FAILURE;
    }
    let Some(tree) = parser.parse(&source, None) else {
        eprintln!("parse produced no tree");
        return ExitCode::FAILURE;
    };

    dump(tree.root_node(), source.as_bytes(), 0, None);
    ExitCode::SUCCESS
}
