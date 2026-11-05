// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! Dev harness: measure what a targeted edit costs versus a whole-file rewrite, on a
//! real file and a real warning.
//!
//! Usage:
//!   cargo run -p spire-esp32 --example measure_targeted_edit -- <file> <line> <col> "<warning>"
//!
//! `line` and `col` are 1-based (the compiler's convention). The harness builds the
//! exact prompts the coordinator builds, and runs the exact `edit_and_render` the
//! targeted path runs, so the printed numbers are the design's numbers, not a
//! re-derivation.

use std::process::ExitCode;

use spire_esp32::build::generic_helpers::{
    estimate_tokens, warning_edit_prompt, warning_fix_prompt,
};
use spire_esp32::build::targeted_edit::{edit_and_render, locate_node};

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let (Some(file), Some(line_s), Some(col_s), Some(warning)) =
        (args.next(), args.next(), args.next(), args.next())
    else {
        eprintln!("usage: measure_targeted_edit <file> <line> <col> \"<warning>\"");
        return ExitCode::FAILURE;
    };
    let (Ok(line), Ok(col)) = (line_s.parse::<u64>(), col_s.parse::<u64>()) else {
        eprintln!("line and column must be numbers (1-based)");
        return ExitCode::FAILURE;
    };
    let Ok(source) = std::fs::read_to_string(&file) else {
        eprintln!("cannot read {file}");
        return ExitCode::FAILURE;
    };

    let Some(span) = locate_node(&source, (line - 1) as usize, (col - 1) as usize) else {
        eprintln!("no unit contains {line}:{col} in {file}");
        return ExitCode::FAILURE;
    };
    let node = &source[span.start_byte..span.end_byte];

    // The prompts, exactly as the coordinator builds them for each mode.
    let whole_prompt = warning_fix_prompt(&file, &source, std::slice::from_ref(&warning));
    let edit_prompt = warning_edit_prompt(&file, line, col, node, &warning);

    // Completion lower bounds: a whole-file model must re-emit the file; a targeted
    // model emits just the replacement (and zero tokens to delete a dead store).
    let whole_completion = estimate_tokens(&source);
    let edit_completion = estimate_tokens(node);

    // A sample fix — delete the dead store — so the targeted diff is real and measured.
    // A whole-file rewrite's diff *surface* is the whole file the model re-emits.
    let Some(deleted) = edit_and_render(&source, (line - 1) as usize, (col - 1) as usize, "")
    else {
        eprintln!("deleting the node did not parse — is the position inside a full unit?");
        return ExitCode::FAILURE;
    };
    let (removed, added) = changed_lines(&source, &deleted);

    let total_lines = source.lines().count();
    println!("file:     {file} ({total_lines} lines)");
    println!("warning:  {warning}");
    println!("node:     {line}:{col} · `{}`", preview(node));
    println!();
    println!("            prompt ~tok   completion ~tok   diff");
    println!(
        "whole-file  {:<13} {:<18} surface = {total_lines} lines",
        estimate_tokens(&whole_prompt),
        whole_completion
    );
    println!(
        "targeted    {:<13} {:<18} -{removed}/+{added} line(s) (delete = 0 completion)",
        estimate_tokens(&edit_prompt),
        edit_completion
    );
    ExitCode::SUCCESS
}

/// The node's text, collapsed to one line for the report.
fn preview(text: &str) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out: String = collapsed.chars().take(60).collect();
    if collapsed.chars().count() > 60 {
        out.push('\u{2026}');
    }
    out
}

/// Lines removed/added between two texts, by trimming the common head and tail. Exact
/// for a single-node edit, where nothing moves or reorders.
fn changed_lines(original: &str, edited: &str) -> (usize, usize) {
    let a: Vec<&str> = original.lines().collect();
    let b: Vec<&str> = edited.lines().collect();
    let prefix = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let suffix = a
        .iter()
        .rev()
        .zip(b.iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    (
        a.len().saturating_sub(prefix + suffix),
        b.len().saturating_sub(prefix + suffix),
    )
}
