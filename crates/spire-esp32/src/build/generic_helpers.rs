// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! Shared helpers for the language-specific build modules.
//!
//! `run_cmd` executes an external command in a project directory and captures
//! structured `BuildOutput`. `parse_key_value` extracts `name` / `version` /
//! `description` from a simple `key = value` config file, optionally scoped to
//! a `[section]` (empty section = whole file). `cpp_syntax_check` validates C++
//! against the tree-sitter grammar — source *parsing* into graph nodes lives in
//! `ast_parse`, not here.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Instant;
use tokio::process::Command;

use super::BuildOutput;
use sha2::{Digest, Sha256};
use spire_core::build_types::{BuildMetadata, BuildSpec};

/// Execute a program in a project dir and capture structured output.
pub async fn run_cmd(path: &Path, program: &str, args: &[&str]) -> Result<BuildOutput, String> {
    run_cmd_with_env(path, program, args, &[]).await
}

/// Execute a program in a project dir with an optional env overrides list,
/// capturing structured output. `working_dir` (when non-empty) is joined onto
/// `path` so a `BuildSpec` can target a subdirectory of the module root.
pub async fn run_cmd_with_env(
    path: &Path,
    program: &str,
    args: &[&str],
    env: &[(String, String)],
) -> Result<BuildOutput, String> {
    let start = Instant::now();
    // A GUI-launched process's `PATH` is not a login shell's: a tool that is installed under
    // Homebrew (or in a rustup toolchain) can be invisible here. Resolve before spawning, and leave
    // a name that *is* on `PATH` alone so the recorded command stays the one a person would type.
    let program = super::environment::resolve_program(program);
    let command_str = format!("{program} {}", args.join(" "));
    let mut cmd = Command::new(&program);
    cmd.current_dir(path)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in env {
        cmd.env(k, v);
    }
    let output = cmd
        .output()
        .await
        .map_err(|e| format!("Failed to execute {program}: {e}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    Ok(BuildOutput {
        success: output.status.success(),
        command: command_str,
        duration_secs: start.elapsed().as_secs_f64(),
        output: if stderr.is_empty() {
            stdout
        } else {
            format!("{stdout}\n{stderr}")
        },
        exit_code: output.status.code(),
    })
}

/// `[package] name` from the project's `Cargo.toml`, or `None`.
///
/// A crate's binary is named after its package unless a `[[bin]]` section overrides it — and when
/// it does, the derived path simply does not exist and the caller's refusal names the path it
/// looked for, which is more useful than running whatever it found.
///
/// Read by hand rather than with a TOML parser: it is one key, and the modules that need it already
/// read their manifests this way.
pub fn cargo_package_name(root: &Path) -> Option<String> {
    let content = std::fs::read_to_string(root.join("Cargo.toml")).ok()?;
    let mut in_package = false;
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_package = trimmed == "[package]";
            continue;
        }
        if !in_package {
            continue;
        }
        if let Some(value) = trimmed.strip_prefix("name") {
            if let Some(value) = value.trim_start().strip_prefix('=') {
                let name = value.trim().trim_matches('"').trim();
                if !name.is_empty() {
                    return Some(name.to_string());
                }
            }
        }
    }
    None
}

/// The binary a `cargo build --target <triple>` writes, or `None` when its name cannot be known.
///
/// `target/<triple>/<profile>/<name>`: the triple is a **subdirectory** because `--target` was
/// passed (a host build puts the binary straight in `target/<profile>/`), and the profile is
/// `release` only for a release build — flashing a debug artifact from the release path, or the
/// reverse, is a wrong-binary flash that no tool would catch.
///
/// `explicit` wins when given (a `[[bin]]` name, or an artifact some other step produced);
/// otherwise the name is `package`, falling back to the `[package] name` in `Cargo.toml`.
///
/// Shared by the platform build modules (esp-idf, rp2040): both cross-compile with `--target`, so
/// both derive the artifact the same way and only the invocation differs.
pub fn cargo_artifact_path(
    root: &Path,
    triple: &str,
    mode: &str,
    package: Option<&str>,
    explicit: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(explicit) = explicit {
        // Relative paths are relative to the project, like every other path in a build request.
        return Some(if explicit.is_absolute() {
            explicit.to_path_buf()
        } else {
            root.join(explicit)
        });
    }
    let name = package
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .or_else(|| cargo_package_name(root))?;
    let profile = if mode.eq_ignore_ascii_case("release") {
        "release"
    } else {
        "debug"
    };
    Some(root.join("target").join(triple).join(profile).join(name))
}

/// A host `[program, args…]` as a [`BuildSpec`] — the counterpart to a `cargo` invocation.
///
/// **No environment**, deliberately: a flasher is a host binary (cargo-installed), so unlike a
/// cross-build it needs neither a toolchain on `PATH` nor a vendor SDK's variables. Setting them
/// here would be cargo-cult, and a `PATH` that hides the user's own tools is a real failure mode
/// rather than a theoretical one.
pub fn build_spec_from_command(mut command: Vec<String>) -> BuildSpec {
    // The builders always name a program, so the first element is the program; the empty case is
    // handled rather than asserted so a future caller that passes nothing gets an empty command
    // that fails visibly, not a panic in a flash path.
    let arguments = if command.is_empty() {
        Vec::new()
    } else {
        command.split_off(1)
    };
    BuildSpec {
        command: command.into_iter().next().unwrap_or_default(),
        arguments,
        working_dir: String::new(),
        env: Vec::new(),
    }
}

/// Execute a normalized `BuildSpec` invocation: `working_dir` (relative to the
/// module root) is joined onto `path`, env overrides are applied, and the
/// command's stdout/stderr are captured into a `BuildOutput`. Modules route
/// `Build`/`BuildStreaming` directly to this when the selected target carries a
/// `build_spec`.
pub async fn run_build_spec(path: &Path, spec: &BuildSpec) -> Result<BuildOutput, String> {
    let cwd = if spec.working_dir.is_empty() {
        path.to_path_buf()
    } else {
        path.join(&spec.working_dir)
    };
    let args: Vec<&str> = spec.arguments.iter().map(|s| s.as_str()).collect();
    run_cmd_with_env(&cwd, &spec.command, &args, &spec.env).await
}

/// Convert a byte offset in a string to a (1-based line, 0-based col).
pub fn offset_to_line_col(content: &str, offset: usize) -> (u32, u32) {
    let mut line = 1u32;
    let mut col = 0u32;
    for (i, ch) in content.char_indices() {
        if i >= offset {
            break;
        }
        if ch == '\n' {
            line += 1;
            col = 0;
        } else {
            col += 1;
        }
    }
    (line, col)
}

/// Compute a SHA-256 hex digest of file content (for incremental re-parse).
pub fn sha256_hex(content: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(content.as_bytes());
    format!("{:x}", hasher.finalize())
}

/// Extract `name` / `version` / `description` from a `key = value` config.
///
/// `section` may be empty (parse the whole file) or a heading like `[project]`.
pub fn parse_key_value(path: &Path, config: &str, section: &str) -> Result<BuildMetadata, String> {
    let content = std::fs::read_to_string(path.join(config))
        .map_err(|e| format!("Failed to read {config}: {e}"))?;
    let mut name = None;
    let mut version = None;
    let mut description = None;
    let mut in_section = section.is_empty();

    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_section = section.is_empty() || trimmed[1..trimmed.len() - 1] == *section;
            continue;
        }
        if !in_section {
            continue;
        }
        let lower = trimmed.to_lowercase();
        if name.is_none() && lower.starts_with("name = ") {
            if let Some(val) = trimmed.split('=').nth(1) {
                name = Some(val.trim().trim_matches('"').trim_matches('\'').to_string());
            }
        }
        if version.is_none() && lower.starts_with("version = ") {
            if let Some(val) = trimmed.split('=').nth(1) {
                version = Some(val.trim().trim_matches('"').trim_matches('\'').to_string());
            }
        }
        if description.is_none() && lower.starts_with("description = ") {
            if let Some(val) = trimmed.split('=').nth(1) {
                description = Some(val.trim().trim_matches('"').trim_matches('\'').to_string());
            }
        }
    }

    Ok(BuildMetadata {
        project_name: name,
        description,
        version,
        config_files: vec![config.to_string()],
        project_path: Some(path.to_string_lossy().to_string()),
        ..Default::default()
    })
}

/// Curated `spire-actor` + `spire-core` API surface injected into the fill
/// prompt for **SpireApp** projects, so the LLM builds on the actual framework
/// instead of inventing APIs.
pub fn spire_framework_hints() -> String {
    r#"SPIRE FRAMEWORK (spire-actor + spire-core) — build the app on these:

Spire-core API surface:
- build_types: BuildMetadata, BuildSpec, ProjectStructure, ProjectDomain,
  Dependency, BuildTarget, Platform (registry via Platform::from_registry)
- embedder::candle_embedder: CandleEmbedder — embed() -> embeddings; defaults
  to 384 dims; set SPIRE_USE_METAL=1 at runtime for the Metal/GPU backend
- rag: ingest + query over the ~/.spire/knowledge manifests (see docs/rag.md)
- subsystems::llm: LlmMessage::Complete { prompt, role, reply_to } with
  LlmModelRole::{Planning, Coding, ...}
- modules::FilesystemMessage: CreateDirectory / WriteFile / ReadFile
- config: config_dir(), Settings (API keys, model selection)
- actors: ToolInfo and the actor message protocol

Spire-actor API surface:
- Actor trait: `Actor` with an associated Message type + async handle(msg)
- Long-lived child actors spawned once at startup (the pattern spire-esp32 uses
  for its build/planning/rag actors); wire them with mpsc channels + oneshot
  reply_to, then route JSON requests to them.

Conventions:
- Keep `spire_send_json` (#[no_mangle] extern "C", JSON in -> JSON out) and
  `spire_free_string` exported from the crate: the SwiftUI app dlopens the
  dylib and talks JSON over these two symbols.
- App logic lives under crates/<crate>/src and the SwiftUI views under
  ui/swift/Sources (the fill roots). Build configs, the FFI bridge and
  assemble-app.sh are structural — never rewrite them.
- Deps are declared ONCE via declare_dependencies against the crate manifest."#
        .to_string()
}

/// One C++ syntax error: (line, col) + the tree-sitter node kind + context.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CppSyntaxError {
    pub line: u32,
    pub col: u32,
    pub kind: String,
    pub context: String,
}

/// Result of a structural C++ syntax check (tree-sitter CST).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CppSyntaxReport {
    pub ok: bool,
    #[serde(default)]
    pub errors: Vec<CppSyntaxError>,
}

/// Build a tree-sitter C++ parser (fresh per call — `Parser` is not Sync).
fn cpp_parser() -> tree_sitter::Parser {
    let mut p = tree_sitter::Parser::new();
    let _ = p.set_language(&tree_sitter_cpp::LANGUAGE.into());
    p
}

/// The C++ tree-sitter parser, for callers that need node SPANS.
///
/// `parse_with_tree_sitter` deliberately produces the canonical `AstNode` model, which
/// carries no byte offsets — so anything doing byte-precise work (locating the node a
/// diagnostic points at, replacing exactly that span) needs the raw tree instead. Sharing
/// this parser keeps "which grammar" in one place.
pub(crate) fn cpp_parser_for_spans() -> tree_sitter::Parser {
    cpp_parser()
}

/// Structural C++ syntax check using the same `tree-sitter-cpp` CST the
/// structural edit tooling consumes. `ok == false` means the parser hit
/// ERROR/MISSING nodes.
/// Structural only — missing `#include`s / ill-typed expressions need a compiler.
pub fn cpp_syntax_check(content: &str) -> CppSyntaxReport {
    let mut parser = cpp_parser();
    let Some(tree) = parser.parse(content, None) else {
        return CppSyntaxReport {
            ok: false,
            errors: Vec::new(),
        };
    };
    let root = tree.root_node();
    if !root.has_error() {
        return CppSyntaxReport {
            ok: true,
            errors: Vec::new(),
        };
    }
    let mut errors = Vec::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if node.is_error() || node.is_missing() {
            let (row, col) = (node.start_position().row, node.start_position().column);
            let context = content
                .lines()
                .nth(row)
                .map(|l| l.trim().to_string())
                .unwrap_or_default();
            errors.push(CppSyntaxError {
                line: row as u32 + 1,
                col: col as u32 + 1,
                kind: node.kind().to_string(),
                context,
            });
            continue; // don't descend into erroneous nodes
        }
        // **Every** child, not just the named ones: a missing token — the `;` or `}` a truncated
        // reply never wrote — is an *unnamed* node, so `named_children` walked straight past the
        // one thing that was wrong. The reply then failed the check with no location at all, and
        // the retry prompt named nothing.
        let mut cursor = node.walk();
        for c in node.children(&mut cursor) {
            stack.push(c);
        }
    }
    CppSyntaxReport { ok: false, errors }
}

/// Describe a reply that never became a file because decoding collapsed, or `None`.
///
/// Only ever asked about a reply that has **already failed** [`cpp_syntax_check`], so a false
/// positive costs nothing but a differently-worded retry — the reply is being refused either way.
/// It exists because the syntax report cannot describe this failure honestly. Both replies kept
/// from a live SHT20 run were pure collapse:
///
/// * `sht20.cpp`: 27 536 bytes, `​```cpp using BlockMarker... ` repeated 600 times, 20 newlines;
/// * `sht20_test.cpp`: 4 406 bytes in **one** line, `spire_idf_components_sensirion_…` ×26.
///
/// Neither phrase appears anywhere in the prompt — they are invented — and neither has a first
/// syntax error to repair, because there is no structure left to have an error *in*. The retry
/// prompt nevertheless said "had C++ syntax errors: line 10 col 1: ERROR", which points the model
/// at the symptom and asks it to fix a line that is already nonsense.
///
/// The test is byte-share, not line length. A *good* rewrite of the same file carried a
/// 1 214-byte line — 31% of the reply — and parsed, so "long line" alone would have called it a
/// loop; the loop above was 95%.
/// How many times the most-repeated 24-byte window inside `text` occurs, ignoring
/// windows made of fewer than four distinct bytes.
///
/// This separates the two ways a reply can contain one enormous line. A wide
/// string literal (`"xxxx…"`, 1,200 bytes on one line) is legitimate and has no
/// variety, so it scores zero. A line that is `// NOLINT(readability-magic-numbers)`
/// repeated fifty times because the model could not emit `\n` scores fifty.
fn most_repeated_window(text: &str) -> usize {
    const W: usize = 24;
    let bytes = text.as_bytes();
    if bytes.len() < W {
        return 1;
    }
    let mut counts: std::collections::HashMap<&[u8], usize> = std::collections::HashMap::new();
    for i in 0..=bytes.len() - W {
        let window = &bytes[i..i + W];
        let mut seen = [false; 256];
        let mut distinct = 0usize;
        for &b in window {
            if !seen[b as usize] {
                seen[b as usize] = true;
                distinct += 1;
            }
        }
        if distinct < 4 {
            continue;
        }
        *counts.entry(window).or_insert(0) += 1;
    }
    counts.values().copied().max().unwrap_or(1)
}

pub fn describe_collapse(text: &str) -> Option<String> {
    let total = text.len();
    if total < 400 {
        return None; // too short to tell a loop from a small file
    }
    let mut longest = 0usize;
    let mut widest = "";
    let mut lines = 0usize;
    let mut repeats: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for line in text.lines().map(str::trim_end) {
        if line.trim().is_empty() {
            continue;
        }
        lines += 1;
        if line.len() > longest {
            longest = line.len();
            widest = line;
        }
        *repeats.entry(line).or_insert(0) += 1;
    }
    // A single line is a collapse when it is half the reply, or when it is long
    // and the same phrases keep coming back inside it. The share alone missed the
    // case that got through: a 6,727-char reply whose line 73 was 2,351 chars of
    // `// NOLINT(...)` with no newline between the repeats — 35%, under half.
    // Length alone is not enough either, because a 1,200-char string literal on
    // one line is a legitimate file; so ask that one line whether it repeats.
    if longest * 2 >= total || (longest >= 400 && most_repeated_window(widest) >= 10) {
        return Some(format!(
            "one line of {longest} characters out of {total} — the newlines are gone"
        ));
    }
    if let Some((line, count)) = repeats.into_iter().max_by_key(|(_, n)| *n) {
        if count >= 8 && count * 2 >= lines {
            return Some(format!(
                "the same {} characters repeated {count} times in {lines} lines",
                line.len()
            ));
        }
    }
    None
}

/// Strip a ```code fence (optionally tagged `cpp`) from an LLM response so the
/// returned text is a raw file. Shared by the coordinator's whole-file repair
/// flows.
///
/// The fence is looked for at the start of **any** line, not only at byte 0,
/// because a reasoning model answers in stages: it narrates what it is about to
/// output and only then writes the block. A `sht20.hpp` rewrite opened with
/// "```cpp included below```cpp block follows after analysis completes…" and
/// went on for 2.6 KB of that before it ever produced the file. Taking the fence
/// only when it is the first byte threw such an answer away with the prose in
/// front of it — and the 15-byte fragment it then returned ("included below")
/// read like a short answer rather than like a reply that never got to the point.
pub fn strip_code_fences(text: &str) -> String {
    let t = text.trim();
    // Where the block's body starts: just past the first fence that stands on a line of its own.
    let mut body_start = None;
    let mut offset = 0usize;
    for line in t.split_inclusive('\n') {
        let indent = line.len() - line.trim_start().len();
        if line.trim_start().starts_with("```") {
            body_start = Some(offset + indent + 3);
            break;
        }
        offset += line.len();
    }
    // No fence at all: the reply is the text, whatever it is.
    let Some(body_start) = body_start else {
        return t.to_string();
    };
    // The rest of the opening line is the language tag (`cpp`, `json`, …), not code.
    let body = &t[body_start..];
    let body = match body.find('\n') {
        Some(newline) => &body[newline + 1..],
        None => "",
    };
    // The code runs to the next fence that stands on a line of its own. With none — a reply cut
    // off mid-file — everything left is the salvage, as before.
    let mut end = body.len();
    let mut offset = 0usize;
    for line in body.split_inclusive('\n') {
        let indent = line.len() - line.trim_start().len();
        if line.trim_start().starts_with("```") {
            end = offset + indent;
            break;
        }
        offset += line.len();
    }
    body[..end].trim().to_string()
}

/// The **whole file** a rewrite reply states: [`strip_code_fences`], with the one newline a file
/// ends in.
///
/// The stripper has to trim — the fence line, the blank line a model sometimes leaves inside it, the
/// prose around it — and that trim also takes the file's last byte. Writing the result anyway leaves a
/// component's file without the newline every other file in the tree has, which is both a whole-file
/// diff for a one-line change and an exactness the gate cannot see (a compiler does not care). A live
/// audit of all ten components showed exactly that: every regenerated file differed from the one it
/// replaced by nothing but its final newline.
///
/// Only for a value that *is* a file. A path list or a prose answer stays with
/// [`strip_code_fences`], where the trailing newline is not part of what was asked.
pub fn strip_code_block_as_file(text: &str) -> String {
    let mut body = strip_code_fences(text);
    if !body.is_empty() && !body.ends_with('\n') {
        body.push('\n');
    }
    body
}

/// Whether a node replacement carries no code at all: only whitespace and comments.
///
/// A warning fix that *removes* something — a dead store, an unused variable — is a
/// deletion, and [`warning_edit_prompt`] asks for one by returning an empty block. Models
/// rarely emit an empty block: a chat template that dislikes empty content, or the habit of
/// answering with a comment, turns "nothing belongs here" into `// dead`. That answer is
/// not a fix — spliced in, it silences the analyzer but leaves a line of prose behind on
/// every pass, and the node it replaced never leaves the file.
///
/// Both answers mean the same thing, so the caller collapses them: see
/// `CoordinatorActor::propose_warning_edit_for`, which turns a code-free replacement into
/// `""`, and `Autofix`'s `propose`, which reads an empty replacement for a targeted warning
/// as the deletion it is instead of the failed answer it used to look like.
///
/// String and character literals need no special handling: a quote is a non-whitespace char
/// outside a comment, so a replacement that is a bare literal (`"http://example"`) is code
/// whatever it spells.
pub fn is_code_free(text: &str) -> bool {
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '/' && chars.peek() == Some(&'/') {
            // Line comment: drop to the newline, which the whitespace arm then ignores.
            while chars.peek().is_some_and(|&n| n != '\n') {
                chars.next();
            }
        } else if c == '/' && chars.peek() == Some(&'*') {
            chars.next();
            // Block comment. Unterminated still counts as a comment: a reply cut off after
            // `/* dead` said no code either.
            let mut prev = '\0';
            for n in chars.by_ref() {
                if prev == '*' && n == '/' {
                    break;
                }
                prev = n;
            }
        } else if !c.is_whitespace() {
            return false;
        }
    }
    true
}

/// How many refused rewrites are kept. Each keeps a prompt and two replies beside it, and a
/// component whose every file fails leaves a handful of directories per attempt — so this is a
/// rolling window, not an archive: an app left running would otherwise fill a disk, and the newest
/// are the ones worth reading.
pub const KEPT_REJECTED_REWRITES: usize = 40;

/// Where a refused rewrite is kept: `<config>/logs/rejected-rewrites/`.
pub fn rejected_rewrite_root() -> PathBuf {
    spire_core::config::config_dir()
        .join("logs")
        .join("rejected-rewrites")
}

/// Keep the answer a structural check refused, and the question it was an answer *to*.
///
/// A rewrite that does not parse is **deleted by design** — `llm_rewrite` refuses it and no caller
/// may write it — so without a copy the only evidence left is a byte count in the log. That is not
/// enough to act on: "the model returned garbage" and "we mangled what it returned" produce the
/// same number, and only one of them is the model's fault. The fence-stripper is a real suspect
/// here, because it returns a reply *verbatim* whenever the model puts prose before the fence.
///
/// The prompt is kept for the same reason. A reply is only junk *relative to* what it was asked,
/// and a prompt that has grown to tens of kilobytes around a three-kilobyte file is itself a
/// candidate cause — which the note records so the sizes are visible without measuring anything.
///
/// Best-effort throughout: a diagnostic that cannot be written must never fail the edit it was
/// diagnosing, so every filesystem error comes back as `None`.
///
/// Returns the notes file, which is the one to open first — the reply sits beside it.
pub fn keep_rejected_rewrite(
    file: &str,
    attempt: usize,
    prompt: &str,
    reply: &str,
    stripped: &str,
    check: &CppSyntaxReport,
) -> Option<PathBuf> {
    keep_rejected_rewrite_under(
        &rejected_rewrite_root(),
        file,
        attempt,
        prompt,
        reply,
        stripped,
        check,
    )
}

/// [`keep_rejected_rewrite`] against an explicit directory, so a test can read what it wrote.
pub fn keep_rejected_rewrite_under(
    root: &Path,
    file: &str,
    attempt: usize,
    prompt: &str,
    reply: &str,
    stripped: &str,
    check: &CppSyntaxReport,
) -> Option<PathBuf> {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    // The file's own name, because that is what one looks for afterwards; anything a path may carry
    // beyond a name is flattened so the directory stays one level deep.
    let slug: String = file
        .rsplit('/')
        .next()
        .unwrap_or("rewrite")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let dir = root.join(format!("{stamp}-{slug}-attempt{}", attempt + 1));
    std::fs::create_dir_all(&dir).ok()?;
    std::fs::write(dir.join("prompt.txt"), prompt).ok()?;
    std::fs::write(dir.join("reply-raw.txt"), reply).ok()?;
    std::fs::write(dir.join("reply-stripped.txt"), stripped).ok()?;

    let mut notes = format!(
        "file: {file}\nattempt: {}\nprompt: {} chars\nreply: {} chars\n\
         after fence-stripping: {} chars\nstructural check: {}\n",
        attempt + 1,
        prompt.chars().count(),
        reply.chars().count(),
        stripped.chars().count(),
        if check.ok { "passed" } else { "failed" }
    );
    if let Some(why) = describe_collapse(stripped) {
        notes.push_str(&format!("\nstructure: decoding collapsed — {why}\n"));
    }
    if check.errors.is_empty() {
        notes.push_str("\nno tree-sitter error was reported\n");
    } else {
        notes.push_str(&format!("\n{} tree-sitter error(s):\n", check.errors.len()));
        for error in check.errors.iter().take(20) {
            notes.push_str(&format!(
                "  line {} col {}: {}\n    {}\n",
                error.line, error.col, error.kind, error.context
            ));
        }
        if check.errors.len() > 20 {
            notes.push_str("  …\n");
        }
    }
    let notes_path = dir.join("notes.txt");
    std::fs::write(&notes_path, notes).ok()?;
    prune_rejected_rewrites(root, KEPT_REJECTED_REWRITES);
    Some(notes_path)
}

/// Drop the oldest kept rewrites beyond `keep`.
///
/// The directory name starts with the epoch millisecond it was written at, so sorting the names
/// sorts chronologically and no metadata has to be read.
pub fn prune_rejected_rewrites(root: &Path, keep: usize) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    let mut dirs: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    if dirs.len() <= keep {
        return;
    }
    dirs.sort();
    for stale in &dirs[..dirs.len() - keep] {
        let _ = std::fs::remove_dir_all(stale);
    }
}

/// the single-file dashboard flow, where there is nothing extra to show.
pub fn compile_fix_prompt(
    path: &str,
    content: &str,
    errors: &[String],
    related: &[(String, String)],
) -> String {
    let mut out = String::new();
    out.push_str("Fix the COMPILER diagnostics in this C/C++ file by rewriting the WHOLE file.\n");
    out.push_str(&format!("File: {path}\n\nDiagnostics:\n"));
    for (i, e) in errors.iter().enumerate() {
        out.push_str(&format!("{}. {}\n", i + 1, e));
    }
    out.push_str(&format!("\nCurrent content:\n```cpp\n{content}\n```\n"));
    // A mismatch spread across two files is fixed by lining them up, and the model can only do that
    // if it sees both. Read-only: the repair still rewrites exactly one file.
    if !related.is_empty() {
        out.push_str(
            "\nOther files the compiler named, shown only so you can see the types that must line \
             up. Do NOT rewrite these:\n",
        );
        for (rel_path, rel_content) in related {
            out.push_str(&format!("\n// {rel_path}\n```cpp\n{rel_content}\n```\n"));
        }
    }
    out.push_str(
        "\nReturn ONLY the complete corrected file inside a single ```cpp block.\n\
         Change ONLY what is required to resolve the reported diagnostics. Keep every \
         other line, signature, include and behaviour byte-identical: do NOT reformat, \
         do NOT reorder includes, do NOT rename anything, and add no commentary outside \
         the code block.",
    );
    out
}

/// One thing a compiler complained about, with everything it printed around it.
///
/// The three parts are all load-bearing for a repair pass, and the first one is why this is a struct
/// rather than a `Vec<String>`:
///
///  * **`related`** is the `In file included from …` chain and the files the `note:` lines name. The
///    fix usually lives in one of *these*, not in `file`. A live build of a generated application
///    reported `no matching function for call to 'app::Sampler::Sampler(…)'` inside the **library's**
///    `scheduler.hpp` — a header the application may not change — while the mistake was the
///    spawn call in `main.cpp`; a repair that read only the blamed file would look at the wrong file
///    and give up;
///  * **`lines`** carries the `note:` lines, which say what the compiler expected
///    (`no known conversion for argument 2 from 'ActorRef<Reading>' to 'ActorRef<Offsets>'` is the
///    whole repair, and passing it on costs nothing);
///  * **`file`** is the blamed file, kept as printed: it is what a diagnostics list keys by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildDiagnostic {
    /// The file the compiler blamed, exactly as it printed it.
    pub file: String,
    /// Every other file named around this diagnostic, innermost first: the include chain above it and
    /// the files its `note:` lines point at.
    pub related: Vec<String>,
    /// The `error:` line and the `note:` lines under it, verbatim, in the order they were printed.
    pub lines: Vec<String>,
}

impl BuildDiagnostic {
    /// The files a repair pass could act on, in the order it should try them: the file the compiler
    /// **blamed** first, then the files around it.
    ///
    /// The blamed file wins whenever a repair may touch it, because *the compiler blamed this file* is
    /// the strongest signal there is — a syntax error is in *that* file and nowhere else. The chain and
    /// the notes are the fallback that makes the interesting case work: a mismatch reported inside the
    /// library's `scheduler.hpp` is a call in the `main.cpp` that included it, and a repair that never
    /// looked past the blamed file would look at a header it must not change.
    ///
    /// The order was the other way round first, and a live run found the cost: a syntax error in
    /// `main/touch.hpp` arrived under an `In file included from …/main/main.cpp:8:` chain, so the repair
    /// rewrote `main.cpp` and left the broken file exactly as broken.
    pub fn candidates(&self) -> Vec<&str> {
        std::iter::once(self.file.as_str())
            .chain(self.related.iter().map(String::as_str))
            .collect()
    }

    /// Whether this is an overload-resolution failure — the one error structure whose fix is genuinely
    /// ambiguous between the two files it names.
    ///
    /// `no matching function for call to 'app::Power::Power(…)'` over a `candidate:` note that says
    /// `no known conversion for argument 1 from 'ActorRef<app::Report>' to 'ActorRef<app::Battery>'`
    /// is a structure a live build produced: the spawn site passed `ActorRef<Report>` and the constructor
    /// wanted `ActorRef<Battery>`, and **either** could be the mistake. A repair that fixed only the
    /// first fillable candidate — the call site, which the include chain reaches before the note —
    /// looped forever, because `main.cpp` cannot be made to match a declaration that is itself wrong.
    pub fn is_overload_mismatch(&self) -> bool {
        self.lines.iter().any(|line| {
            line.contains("no matching function for call")
                || line.contains("no known conversion for argument")
        })
    }
}

/// Read a compiler's output into the diagnostics a repair pass acts on.
///
/// Compilers print `path:line:col: error: …`, the `note:` lines that explain it, and — when the error
/// sits inside a header — an `In file included from …` chain above it. A line that is none of those is a
/// continuation (the source line, a caret diagram) and belongs to nothing. Warnings are **ignored**: a
/// warning is not a broken build, and a pass that rewrote files because of one would be a pass nobody
/// asked for.
///
/// GCC prints a chain as `In file included from A:N:` followed by `from B:N:` continuations, and IDF
/// prints one chain per diagnostic. Both forms are read here, because which one a compiler uses is the
/// compiler's business and not the caller's.
pub fn group_diagnostics(text: &str) -> Vec<BuildDiagnostic> {
    let mut found: Vec<BuildDiagnostic> = Vec::new();
    let mut chain: Vec<String> = Vec::new();

    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("In file included from ") {
            chain = vec![location_file(rest)];
            continue;
        }
        if let Some(rest) = line.trim_start().strip_prefix("from ") {
            if !chain.is_empty() {
                chain.push(location_file(rest));
            }
            continue;
        }
        let Some((file, severity)) = diagnostic_head(line) else {
            continue;
        };
        match severity {
            Severity::Error => found.push(BuildDiagnostic {
                file: file.clone(),
                related: std::mem::take(&mut chain),
                lines: vec![line.trim_end().to_string()],
            }),
            // A note explains the error above it, even when it names a *different* file — which is
            // exactly the case worth catching, because that other file is where the fix goes.
            Severity::Note => {
                if let Some(last) = found.last_mut() {
                    // Deduplicated: an include chain and a note often name the same file, and a
                    // candidate list that repeats itself makes a prompt that repeats itself.
                    if !last.related.contains(&file) {
                        last.related.push(file);
                    }
                    last.lines.push(line.trim_end().to_string());
                }
            }
        }
    }
    found
}

enum Severity {
    Error,
    Note,
}

/// The file and severity a compiler diagnostic line states, or `None` when the line is not one.
///
/// `fatal error:` is tried before `error:` because the former contains the latter. The path is
/// everything before the marker with its `:line:col` stripped, and it must contain no space — a
/// compiler prints `path:line:col: error: message`, and a looser match would turn a *message* that
/// quotes a diagnostic into a filename.
fn diagnostic_head(line: &str) -> Option<(String, Severity)> {
    for (marker, severity) in [
        ("fatal error: ", Severity::Error),
        ("error: ", Severity::Error),
        ("note: ", Severity::Note),
    ] {
        if let Some(at) = line.find(marker) {
            let before = line[..at].trim_end_matches(':').trim();
            if before.is_empty() || before.contains(' ') {
                return None;
            }
            return Some((location_file(before), severity));
        }
    }
    None
}

/// `path:line:col` — or `path:line`, or `path` — to `path`.
fn location_file(location: &str) -> String {
    let trimmed = location.trim_end_matches(':');
    // The column and the line are the last two colon-separated fields, and only when they are numbers:
    // a path may contain a colon, a version number may look like a line.
    match trimmed.rsplit_once(':') {
        Some((head, tail)) if tail.chars().all(|c| c.is_ascii_digit()) => {
            match head.rsplit_once(':') {
                Some((path, line)) if line.chars().all(|c| c.is_ascii_digit()) => path.to_string(),
                _ => head.to_string(),
            }
        }
        _ => trimmed.to_string(),
    }
}

/// The **fillable** files a set of diagnostics points at, each with the diagnostics that named it.
///
/// `fill_roots` is the scaffold's own rule — the directories a model may write into — and it is the
/// whole reason this exists: a repair that could rewrite anything would be a repair that could break the
/// scaffold it was reading. A diagnostic whose every candidate lies outside those roots is left out, and
/// the caller reports it: the mistake is then in a file the **library** owns, and the fix is a person's.
///
/// Candidates are tried in the order [`BuildDiagnostic::candidates`] gives, so a call site beats the
/// header it called into — which is the case a real build produced, where the error was reported inside
/// `scheduler.hpp` and belonged to `main.cpp`. Paths outside `root` are never ours, and a path
/// that is not a file is not repaired either, whatever the compiler said about it.
///
/// The one exception is an overload-resolution failure ([`BuildDiagnostic::is_overload_mismatch`]),
/// whose fix can sit at the call site **or** in the declaration the compiler offered as a `candidate:`.
/// There every fillable candidate gets a repair step, so the pass reaches the header the error was
/// really about instead of rewriting the call site into the same wrong structure forever.
pub fn repairable_sources(
    root: &std::path::Path,
    fill_roots: &[String],
    diagnostics: &[BuildDiagnostic],
) -> Vec<(std::path::PathBuf, Vec<BuildDiagnostic>)> {
    let prefix = format!("{}/", root.to_string_lossy());
    let mut by_file: Vec<(std::path::PathBuf, Vec<BuildDiagnostic>)> = Vec::new();
    for diagnostic in diagnostics {
        // Every other error has one home — the first fillable candidate — and stopping there keeps a
        // repair from sprawling into a file the compiler only named in passing. An overload-resolution
        // failure is the exception: it names a call site *and* the declaration it could not match, and
        // either could carry the fix, so both are repaired.
        let every_fillable_candidate = diagnostic.is_overload_mismatch();
        for candidate in diagnostic.candidates() {
            let relative = candidate.strip_prefix(&prefix).unwrap_or(candidate);
            let path = root.join(relative);
            let inside = fill_roots
                .iter()
                .any(|fill_root| path.starts_with(root.join(fill_root)));
            if !inside || !path.is_file() {
                continue;
            }
            match by_file.iter_mut().find(|(known, _)| known == &path) {
                Some((_, list)) => list.push(diagnostic.clone()),
                None => by_file.push((path, vec![diagnostic.clone()])),
            }
            if !every_fillable_candidate {
                break;
            }
        }
    }
    by_file
}

/// The **other** fillable files the compiler named around a diagnostic, with their current content,
/// for a repair prompt that has to line two files up.
///
/// [`repairable_sources`] decides what the repair may rewrite; this decides what it may *read*. The
/// file already being repaired is left out, as is anything outside the fill roots — the same rule, for
/// the same reason: a repair must not read the library into its own fix. It is read-only context, never
/// a second write, and it is what turns `no known conversion for argument 1 …` from a note the model
/// sees into the second file it needs to reconcile.
pub fn related_sources(
    root: &std::path::Path,
    fill_roots: &[String],
    diagnostics: &[BuildDiagnostic],
    repaired: &std::path::Path,
) -> Vec<(String, String)> {
    let prefix = format!("{}/", root.to_string_lossy());
    let mut out: Vec<(String, String)> = Vec::new();
    let mut seen: Vec<std::path::PathBuf> = Vec::new();
    for diagnostic in diagnostics {
        for candidate in diagnostic.candidates() {
            let relative = candidate.strip_prefix(&prefix).unwrap_or(candidate);
            let path = root.join(relative);
            let inside = fill_roots
                .iter()
                .any(|fill_root| path.starts_with(root.join(fill_root)));
            if !inside || !path.is_file() || path == repaired || seen.contains(&path) {
                continue;
            }
            if let Ok(content) = std::fs::read_to_string(&path) {
                let relative = path
                    .strip_prefix(root)
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_else(|_| path.to_string_lossy().to_string());
                seen.push(path);
                out.push((relative, content));
            }
        }
    }
    out
}

/// Prompt for `modify/code`: carry out a free-text request by rewriting this file.
///
/// Deliberately narrow, in the same spirit as `compile_fix_prompt`: the request is the
/// only reason to touch anything, so the model is told to leave the rest of the file
/// byte-identical. A free-text request is exactly where a model is most tempted to
/// "improve" neighbouring code, and that is the opposite of what a verified,
/// rollback-safe change is for.
pub fn modify_code_prompt(path: &str, content: &str, request: &str) -> String {
    let mut out = String::new();
    out.push_str("Change this C/C++ file by rewriting the WHOLE file, to carry out the request.\n");
    out.push_str(&format!("File: {path}\n\nRequest:\n{request}\n\n"));
    out.push_str(&format!("Current content:\n```cpp\n{content}\n```\n\n"));
    out.push_str(
        "Return ONLY the complete file inside a single ```cpp block.\n\
         Make the smallest change that carries out the request, and keep every other \
         line, signature, include and behaviour byte-identical: do NOT reformat, do NOT \
         reorder includes, do NOT rename anything the request did not name, and add no \
         commentary outside the code block. If the request needs no change in this file, \
         return the file exactly as it is.",
    );
    out
}

/// Prompt for the file-selection step of `modify/code`: which of these files does the
/// request touch?
///
/// The answer is a plain list of paths, for two reasons. The reply stays small and
/// cheap to parse instead of holding several files' contents in one answer; and each
/// rewrite then goes through the same single-file path — and the same structural check
/// — that the compile-fix loop already trusts, so nothing new is written unattended
/// without being parsed first.
pub fn modify_scope_prompt(files: &[String], request: &str) -> String {
    let mut out = String::new();
    out.push_str(
        "A change has been requested. List ONLY the files below that must be edited to \
         carry it out.\n\nRequest:\n",
    );
    out.push_str(request);
    out.push_str("\n\nFiles:\n");
    for file in files {
        out.push_str(&format!("- {file}\n"));
    }
    out.push_str(
        "\nAnswer with one file path per line, exactly as written above, and nothing \
         else. No explanations, no bullets, no code fences. If no file needs to change, \
         answer with the single word NONE.",
    );
    out
}

/// Prompt for the safe-warning phase: clear exactly the listed warnings without
/// changing behaviour.
///
/// The warnings that reach this prompt are only the ones classified as safe
/// (`deadcode.*`, unused values, self-assignment). The instruction to preserve
/// side effects is deliberate: a "dead" store to a volatile or otherwise
/// observable location must not lose its effect.
pub fn warning_fix_prompt(path: &str, content: &str, warnings: &[String]) -> String {
    let mut out = String::new();
    out.push_str("Resolve the ANALYZER warnings in this C/C++ file by rewriting the WHOLE file.\n");
    out.push_str(&format!("File: {path}\n\nWarnings:\n"));
    for (i, w) in warnings.iter().enumerate() {
        out.push_str(&format!("{}. {}\n", i + 1, w));
    }
    out.push_str(&format!("\nCurrent content:\n```cpp\n{content}\n```\n\n"));
    out.push_str(
        "Return ONLY the complete corrected file inside a single ```cpp block.\n\
         Address each reported warning (e.g. remove a value that is stored but never read, \
         or drop an unused variable/parameter) and change NOTHING else: keep every other \
         line, signature, include and behaviour byte-identical. Preserve any side effect of \
         the code you remove — if removing it would change behaviour, leave that code as it \
         is. Do NOT reformat, do NOT reorder includes, do NOT rename anything, and add no \
         commentary outside the code block.",
    );
    out
}

/// A stopgap token estimate: tokens ≈ 4 characters, the rule of thumb for English and
/// code. The provider's real `usage` count replaces this once it is plumbed through
/// `LlmMessage`; until then this makes "what did the prompt and completion cost?" a
/// number the report can print rather than a guess the operator makes.
pub fn estimate_tokens(text: &str) -> usize {
    text.chars().count().div_ceil(4)
}

pub fn warning_edit_prompt(
    path: &str,
    line: u64,
    column: u64,
    node: &str,
    warning: &str,
) -> String {
    let mut out = String::new();
    out.push_str("Resolve the ANALYZER warning below by replacing ONLY the single node at the given position.\n");
    out.push_str(&format!("File: {path}\n\nWarning:\n{warning}\n\n"));
    out.push_str(&format!("Position: line {line}, column {column}\n"));
    out.push_str(&format!(
        "The node to replace (exactly this span):\n```cpp\n{node}\n```\n\n"
    ));
    out.push_str(
        "Return ONLY the replacement for that single node, inside ONE ```cpp block. \
         If the fix is to delete the node (the usual fix for a dead store), return an EMPTY \
         block: the ```cpp opening line and the ``` closing line with nothing between. Never \
         repeat the node unchanged. Otherwise return the corrected statement. Change NOTHING \
         else: do not reformat, reorder, or rename anything, and add no commentary outside \
         the code block.",
    );
    out
}

/// One file a **composition gap** names, with every gap that names it.
///
/// The unit is the file, not the gap, because the write is: a repair rewrites a whole file, so two
/// gaps in one file are one rewrite, and two rewrites of the same file in one round would be one
/// overwriting the other.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefillTarget {
    /// The file, resolved against the project root (`<root>/main/main.cpp`).
    pub path: PathBuf,
    /// Every gap that named it, verbatim, in the order the composition check reported them.
    pub gaps: Vec<String>,
}

/// What a set of composition gaps can be repaired **with**: the files to rewrite, and the gaps no
/// rewrite of a file can answer.
///
/// Both lists are always produced together — the caller reports `unrepaired` beside whatever the
/// targets earned — so a gap cannot be dropped by being neither targeted nor reported.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RefillPlan {
    /// The files a model may rewrite, each with the gaps that named it.
    pub targets: Vec<RefillTarget>,
    /// The gaps that stay a person's: no file of theirs to rewrite. Each is the gap verbatim.
    pub unrepaired: Vec<String>,
}

/// The **file a composition gap names** — the leading `path:line` of a gap that carries a location, and
/// nothing else.
///
/// A gap is a sentence, and the ones that name a place start with it (`main/main.cpp:12 passes …`).
/// The place is the first whitespace-separated token, read through [`location_file`] so `path:line:col`
/// and `path:line` both answer `path`; the token then has to be **a file in this tree** before it
/// counts, which is what keeps a gap that merely *starts* with a word (`the composition was never
/// written: …`) from being read as one that named `the`.
fn gap_file(gap: &str, root: &Path) -> Option<String> {
    let token = gap.split_whitespace().next()?;
    let relative = location_file(token);
    if relative.is_empty() || Path::new(&relative).is_absolute() {
        return None;
    }
    root.join(&relative).is_file().then_some(relative)
}

/// **The scaffold's own entry point** — the source it transcribed the wiring into, which a refill may
/// rewrite *because* the scaffold finished it.
///
/// `main/main.cpp` is a `structural_file` exactly when `main_wiring_complete` says the scaffold wrote
/// every fact of the wiring itself, and that is a rule about a **fill**: a fill re-deriving the spawn
/// order is what broke a live application. A refill is the opposite authority — the tree is already
/// finished and a *later* fact (a component's constructor gained a parameter, a person edited
/// `composition.spire`) made it disagree — so the lock it inherits refuses the one file it exists for.
/// The file is not what the lock was protecting; it is the only place a wiring gap can be written.
///
/// The file is recognised by what it **is**, not by a field added to the stored spec, so a tree
/// scaffolded before this rule keeps no extra record and is still repairable: a structural C++ source
/// **directly inside** a fill root.
///
/// Each of the three halves excludes a file on purpose:
///
///  * **a source, not a header.** `spawn_argument_gaps` holds a call site to the constructor's arity in
///    `constructor_arities`, and the declaration is on the other side of that agreement: an answer free
///    to rewrite the header could move the target instead of the call — the one repair that makes a tree
///    agree by weakening what it agrees with. `main/board.hpp` is structural, C++ and under a fill root,
///    and stays locked, because its buses and addresses are the board report's and not a model's;
///  * **directly inside a fill root.** The scaffold writes its entry point in `source_dir`;
///    `ScaffoldOutput.source_file` is `main/main.cpp`. Without this half the compile check and the host
///    test of a declarations-only component (`components/messages/src/messages_compile_check.cpp`,
///    `components/messages/test/messages_test.cpp`) would be unlocked with it — both structural `.cpp`
///    under `components/`, and neither is wiring a composition gap could name;
///  * **inside a fill root at all.** A path the scaffold locks outside every root it opened is not a file
///    a `fill_root` rule has anything to say about, and this refuses to be the rule that says otherwise.
///
/// What is left in an IDF application is `main/main.cpp` and nothing else: `main/` holds
/// `CMakeLists.txt`, `idf_component.yml`, `main.cpp` and `board.hpp`, and `components/` holds only
/// per-unit directories. `ramen` needs nothing — `main_wiring_complete` never locks a `ramen` chain's
/// file, so its `main.cpp` is already the fill's — and a `ramen` tree therefore keeps being repaired.
fn transcribed_source(relative: &str, fill_roots: &[String]) -> bool {
    let Some((dir, name)) = relative.split_once('/') else {
        return false;
    };
    let source = matches!(name.rsplit('.').next(), Some("cpp" | "cc"));
    let at_root = !name.contains('/');
    let known_root = fill_roots
        .iter()
        .any(|root| root.trim_end_matches('/') == dir);
    source && at_root && known_root
}

/// **The gaps a refill can clear, sorted into the files that would clear them.**
///
/// The permission model is the scaffold's, and it is the whole reason the caller has to have kept the
/// spec: a refill may rewrite a file under a `fill_root` and may not rewrite a `structural_file` — the
/// same rule `project_creation`'s step executor enforces on a fill's writes, applied *before* a model is
/// asked rather than after it answers. The two are written the same way on purpose, down to the
/// empty-`fill_roots` case (empty means "no restriction", which is the opposite of what it reads as).
///
/// **One exception, and it is the reason the exception has a name.** A structural file the scaffold wrote
/// as its own entry point is a repair's to rewrite even though it is never a fill's: see
/// [`transcribed_source`] for why the two authorities differ and why only that file moves. What keeps
/// the exception honest is downstream — every answer to it goes through the fill's own normalizer, and
/// the wiring the scaffold decided is compared as a set before the write
/// ([`crate::build::idf_projects::wiring_removed`]).
///
/// Every gap that no file of the model's answers goes to `unrepaired`, and its two structures are different
/// mistakes worth telling apart here rather than on the wire:
///
///  * **the gap names a locked file** — the scaffold's header, a build config, the compile check, or a
///    composition a person owns. A refill that could rewrite those would be a refill that could break
///    the build it is repairing, or one that wrote a design instead of matching it;
///  * **the gap names no file at all** — `composition_gaps`'s structures: the composition was never written,
///    it uses none of the framework, or it re-declares a component the library owns. No rewrite of one
///    file settles "this tree is a bare loop rather than the reviewed composition": that is a **fill**,
///    or a change to `composition.spire`, and the refusal says so.
pub fn composition_refill_plan(
    root: &Path,
    fill_roots: &[String],
    structural_files: &[String],
    gaps: &[String],
) -> RefillPlan {
    let mut plan = RefillPlan::default();
    for gap in gaps {
        let Some(relative) = gap_file(gap, root) else {
            plan.unrepaired.push(gap.clone());
            continue;
        };
        let path = root.join(&relative);
        // The scaffold's entry point is structural and repairable; every other structural file is not.
        let locked = !transcribed_source(&relative, fill_roots)
            && structural_files.iter().any(|structural| {
                structural.as_str() == relative.as_str()
                    || relative.starts_with(&format!("{}/", structural.trim_end_matches('/')))
            });
        let writable = fill_roots.is_empty()
            || fill_roots
                .iter()
                .any(|fill_root| path.starts_with(root.join(fill_root)));
        if locked || !writable {
            plan.unrepaired.push(gap.clone());
            continue;
        }
        match plan.targets.iter_mut().find(|target| target.path == path) {
            Some(target) => target.gaps.push(gap.clone()),
            None => plan.targets.push(RefillTarget {
                path,
                gaps: vec![gap.clone()],
            }),
        }
    }
    plan
}

/// Prompt for one file a **composition gap** named: clear the gaps by rewriting the whole file.
///
/// Deliberately the same structure as [`compile_fix_prompt`], and for the same reason: the reported lines
/// are the whole request. A composition gap is already a sentence that names the place, says what is
/// wrong with it, and — for a seam or an argument list — says what the fix is; what a model cannot see
/// from the gap alone is the file it is in, the design the file has to match, and, when a fill has
/// rewritten it, what the scaffold had written there before.
///
/// That last block is not a second instruction. The scaffold wrote each constructor and the one `spawn`
/// that calls it together, so its bytes are the wiring the rest of the tree agrees with; shown beside a
/// fill's rewrite, the disagreement a gap reports is visible in one look. It is shown only when the
/// caller has a copy that **differs** from the file as it stands, because a file the fill never touched
/// teaches nothing twice.
pub fn composition_refill_prompt(
    path: &str,
    content: &str,
    gaps: &[String],
    design: Option<&str>,
    scaffold: Option<&str>,
) -> String {
    let mut out = String::new();
    out.push_str(
        "Clear the COMPOSITION gaps in this C/C++ file by rewriting the WHOLE file. Each gap is a fact \
         about the tree disagreeing with the application's design, and this file is where one of them \
         lives.\n",
    );
    out.push_str(&format!("\nFile: {path}\n\nGaps:\n"));
    for (i, gap) in gaps.iter().enumerate() {
        out.push_str(&format!("{}. {}\n", i + 1, gap));
    }
    if let Some(design) = design {
        out.push_str(&format!(
            "\nThe composition this file has to match (`composition.spire`):\n```spire\n{design}\n```\n"
        ));
    }
    if let Some(scaffold) = scaffold {
        out.push_str(
            "\nWhat the scaffold wrote for this file, before a fill rewrote it. Where the two disagree, \
             the scaffold's signatures, argument order and names are the ones the rest of the tree was \
             built against — shown so you can put that agreement back, not so you can restore the file:\n",
        );
        out.push_str(&format!("```cpp\n{scaffold}\n```\n"));
    }
    out.push_str(&format!("\nCurrent content:\n```cpp\n{content}\n```\n"));
    out.push_str(
        "\nReturn ONLY the complete corrected file inside a single ```cpp block.\n\
         Change ONLY what is required to clear the gaps above, and keep the rest of the file — its \
         includes, its other functions, its behaviour — byte-identical: this is a repair, not a fill, \
         so do NOT re-architect the file, do NOT add a unit or a component the design does not state, \
         do NOT reformat, do NOT reorder includes, and add no commentary outside the code block.",
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpp_syntax_check_reports_structural_errors() {
        let ok_content = "namespace demo { struct A { virtual void f() = 0; }; }";
        let r = cpp_syntax_check(ok_content);
        assert!(r.ok, "clean header must pass: {r:?}");

        let bad = "namespace demo { struct A { virtual void f() = 0; ";
        let r = cpp_syntax_check(bad);
        assert!(!r.ok, "unclosed brace must fail");
        assert!(!r.errors.is_empty(), "must report a location");
    }

    #[test]
    fn strip_code_fences_removes_cpp_block() {
        assert_eq!(
            strip_code_fences("```cpp\nint main() {}\n```"),
            "int main() {}"
        );
        assert_eq!(
            strip_code_fences("```\nint main() {}\n```"),
            "int main() {}"
        );
        assert_eq!(strip_code_fences("int main() {}"), "int main() {}");
    }

    /// The instructed deletion answer is an empty block, and the stripper has to hand that
    /// back as an empty string. `is_code_free` is what makes the two answers a model actually
    /// sends — an empty block and a bare comment — mean the same thing to the caller.
    #[test]
    fn an_empty_block_and_a_bare_comment_both_read_as_no_code() {
        assert_eq!(
            strip_code_fences("```cpp\n```"),
            "",
            "the instructed delete"
        );
        assert_eq!(strip_code_block_as_file("```cpp\n```"), "");

        assert!(is_code_free(""), "nothing at all");
        assert!(is_code_free("   \n\t\n"), "whitespace only");
        assert!(is_code_free("// dead"), "what the live model actually sent");
        assert!(is_code_free("// one\n// two\n"), "several line comments");
        assert!(is_code_free("/* removed */"), "a block comment");
        assert!(
            is_code_free("/* unterminated"),
            "a reply cut off inside a comment still said no code"
        );

        assert!(!is_code_free("int dead = 3;"), "code is not code-free");
        assert!(
            !is_code_free("// note\nint dead = 3;"),
            "a comment beside code"
        );
        assert!(
            !is_code_free("\"http://example\""),
            "a literal that only looks like a comment is an expression, so it is code"
        );
    }

    /// A targeted edit's prompt is node-sized, not file-sized: the file body is never
    /// sent, so a fix on a 10 000-line file costs the same as on a 10-line one. That is
    /// the whole reason the targeted path exists.
    #[test]
    fn warning_edit_prompt_is_node_sized_not_file_sized() {
        let prompt = warning_edit_prompt(
            "a.cpp",
            3,
            9,
            "int dead = 2;",
            "Value stored to 'dead' is never read",
        );
        assert!(prompt.contains("int dead = 2;"), "{prompt}");
        assert!(
            prompt.contains("Value stored to 'dead' is never read"),
            "{prompt}"
        );
        assert!(
            !prompt.contains("void f()"),
            "the file body must not be in the prompt: {prompt}"
        );
    }

    /// The stopgap estimator is chars ÷ 4, rounding up, so an empty string is zero and a
    /// four-character string is one.
    #[test]
    fn estimate_tokens_is_chars_over_four() {
        assert_eq!(estimate_tokens(""), 0);
        assert_eq!(estimate_tokens("a"), 1);
        assert_eq!(estimate_tokens("abc"), 1);
        assert_eq!(estimate_tokens("abcdefgh"), 2);
    }

    /// The contrast that justifies the targeted path: the whole-file warning prompt
    /// grows with the file, the edit prompt does not.
    #[test]
    fn whole_file_warning_prompt_scales_with_the_file() {
        let warnings = vec!["Value stored to 'dead' is never read".to_string()];
        let body = "void f() {}\n";
        let small = warning_fix_prompt("a.cpp", body, &warnings);
        let big = warning_fix_prompt("a.cpp", &body.repeat(100), &warnings);
        // The prompt embeds the body once, so it grows by exactly the added content.
        assert_eq!(
            big.len() - small.len(),
            body.len() * 99,
            "the whole-file prompt grows by the file, not by a fixed amount"
        );
    }

    /// A reasoning model narrates before it answers, and the narration arrives as `content` — the
    /// live `sht20.hpp` rejection was 2.6 KB of exactly that. The block has to be found behind it.
    #[test]
    fn a_code_block_behind_the_model_s_own_reasoning_is_found() {
        let reply = "Let me think about the header.\nIt needs one more field.\n\
                     Here is the file:\n```cpp\nstruct sht20 { int a; };\n```\nThat is all.";
        assert_eq!(strip_code_fences(reply), "struct sht20 { int a; };");
        assert_eq!(
            strip_code_block_as_file(reply),
            "struct sht20 { int a; };\n"
        );
    }

    /// No closed block means no file, and what is left has to be the reply as it arrived: shredding
    /// it to a fragment ("included below", the 15 bytes a real `sht20.hpp` rejection logged for a
    /// 2 648-byte answer) reads like a short answer rather than like a model that never got to the
    /// code.
    #[test]
    fn a_reply_with_no_closed_block_keeps_what_it_said() {
        let reply = "```cpp included below```cpp block follows after analysis completes\n\n\
                     Wait - let me re-read carefully - I need just the cpp block\n\n\
                     Now I will provide the final response";
        let kept = strip_code_fences(reply);
        assert!(
            kept.contains("Wait - let me re-read"),
            "the reply survives whole: {kept:?}"
        );
        assert!(!kept.contains("struct"), "{kept:?}");
    }

    /// The two structures a collapsed reply took in a live run, both of which used to be described to
    /// the model as "C++ syntax errors at line 10 col 1".
    ///
    /// `sht20.cpp` came back as `​```cpp using BlockMarker... ` 600 times; `sht20_test.cpp` came
    /// back as 4.4 KB with **no newline in it at all**. Neither fragment is in the prompt. There is
    /// no edit to repair in either, so the retry has to say what actually happened.
    #[test]
    fn a_collapsed_reply_is_described_as_a_loop_not_as_a_syntax_error() {
        let newlines_gone = format!("```cpp {}", "spire_idf_components_sensirion_".repeat(140));
        let why = describe_collapse(&newlines_gone).expect("one 4 KB line is a collapse");
        assert!(why.contains("one line of"), "{why}");
        assert!(why.contains("newlines are gone"), "{why}");

        let repeat_loop = "```cpp using BlockMarker... \n".repeat(600);
        let why = describe_collapse(&repeat_loop).expect("600 identical lines is a collapse");
        assert!(why.contains("repeated 600 times"), "{why}");

        assert_eq!(
            describe_collapse("struct sht20 { int a; };\n"),
            None,
            "a short reply is not a loop just because it is short"
        );
    }

    /// Byte share, not line length: a **good** rewrite of this very file carried a 1 214-byte line
    /// (an inlined table) at 31% of its bytes, and parsed. Calling that a loop would have told a
    /// correct answer to try again in a different structure.
    /// The reply that got past the old 50% rule: 88 lines, one of them 2,351
    /// chars, because the model kept repeating a clang-tidy suppression comment
    /// and could not emit a newline to end the line (frequency_penalty 0.3 made
    /// `\n` the most penalised token in the vocabulary). 35% of the reply is
    /// long enough to be the whole defect when the line repeats itself.
    #[test]
    fn a_long_line_of_repeated_comments_is_a_loop_even_under_half_the_reply() {
        let mut reply = String::from("```cpp\n// SPDX-License-Identifier: GPL-3.0-or-later\n");
        for i in 0..200 {
            reply.push_str(&format!("int value_{i} = {i};\n"));
        }
        reply.push_str("if (!crc_matches(reply)) { ");
        for _ in 0..50 {
            reply.push_str("// NOLINT(readability-magic-numbers) ");
        }
        reply.push_str("}\n```\n");
        let longest = reply.lines().map(str::len).max().unwrap_or(0);
        assert!(
            longest * 2 < reply.len(),
            "fixture: {longest} of {} bytes — this line is deliberately not a majority",
            reply.len()
        );
        let said = describe_collapse(&reply).expect("a repeated line is a loop");
        assert!(
            said.contains("newlines are gone"),
            "the message should name the missing newlines, got {said:?}"
        );
    }

    /// The counterpart: one wide literal is a file, not a loop. Without this the
    /// rule above would refuse every generated lookup table.
    #[test]
    fn a_wide_string_literal_in_a_long_line_is_not_a_loop() {
        let mut reply = String::from("```cpp\nnamespace sht20 {\n");
        for i in 0..80 {
            reply.push_str(&format!("int value_{i} = {i};\n"));
        }
        reply.push_str(&format!("const char table[] = \"{}\";\n", "x".repeat(1200)));
        reply.push_str("}\n```\n");
        assert_eq!(
            describe_collapse(&reply),
            None,
            "1,200 bytes of one repeated character is a table, not a loop"
        );
    }

    #[test]
    fn a_file_with_one_long_line_is_not_mistaken_for_a_loop() {
        let mut file =
            String::from("// SPDX-License-Identifier: GPL-3.0-or-later\nnamespace sht20 {\n");
        for i in 0..60 {
            file.push_str(&format!("static const int value_{i} = {i};\n"));
        }
        file.push_str(&format!(
            "static const char table[] = \"{}\";\n",
            "x".repeat(1200)
        ));
        file.push_str("}\n");
        let longest = file.lines().map(str::len).max().unwrap_or(0);
        assert!(
            longest * 2 < file.len(),
            "fixture: {longest} of {} bytes — the wide line is not a majority",
            file.len()
        );
        assert_eq!(
            describe_collapse(&file),
            None,
            "31% is a wide line, not a loop"
        );
    }

    /// A rewrite that fails the check must say **where**.
    ///
    /// `has_error()` can be set by a *missing* token — an `;`, a `}` — and missing nodes are
    /// unnamed. The walk descended `named_children` only, so a reply that was prose ("included
    /// below", seen live on `sht20.hpp`) failed the check while reporting **zero** errors: the log
    /// had no line to point at, and the retry prompt said "Your previous attempt had C++ syntax
    /// errors: . Fix them", which names nothing at all.
    #[test]
    fn a_failed_check_always_names_a_line() {
        for bad in ["included below\n", "int main() {", "struct A { }; }"] {
            let report = cpp_syntax_check(bad);
            assert!(!report.ok, "{bad:?} must fail the check");
            assert!(
                !report.errors.is_empty(),
                "{bad:?} failed with no error reported: {report:?}"
            );
        }
    }

    /// A rewrite that fails the structural check is deleted by design, so the kept copy is the only
    /// way to read what the model actually said. It has to be the reply **byte for byte** — a
    /// cleaned-up copy would answer the one question the copy exists for: whether the model, or the
    /// fence-stripper, is what broke it.
    ///
    /// This fixture is a real structure, not a synthetic one: a reply arrives with the model's own
    /// narration in front of the fence, and the code behind it is what the check judges. The kept
    /// files have to show both — the raw reply, and the text the check actually saw.
    #[test]
    fn a_rejected_rewrite_is_kept_verbatim_with_the_question_it_answered() {
        let dir = tempfile::TempDir::new().expect("a temp dir");
        let prompt = "Change sht20.cpp\n```cpp\nstruct sht20 { int a; };\n```";
        let reply = "Here is the corrected file:\n```cpp\nstruct sht20 {\n```";
        let stripped = strip_code_block_as_file(reply);
        let check = cpp_syntax_check(&stripped);
        assert_eq!(
            stripped, "struct sht20 {\n",
            "the narration is not the code"
        );
        assert!(!check.ok, "an unclosed brace must not parse");

        let notes = keep_rejected_rewrite_under(
            dir.path(),
            "/proj/components/sht20/src/sht20.cpp",
            0,
            prompt,
            reply,
            &stripped,
            &check,
        )
        .expect("a rejected rewrite must be kept");

        let kept = notes.parent().expect("the notes sit beside the reply");
        let name = kept.file_name().unwrap().to_string_lossy().to_string();
        assert!(name.contains("sht20.cpp"), "{name}");
        assert!(name.ends_with("attempt1"), "{name}");
        assert_eq!(
            std::fs::read_to_string(kept.join("prompt.txt")).unwrap(),
            prompt,
            "the question is kept with the answer"
        );
        assert_eq!(
            std::fs::read_to_string(kept.join("reply-raw.txt")).unwrap(),
            reply,
            "raw, not tidied: the fence and the prose are the evidence"
        );
        assert_eq!(
            std::fs::read_to_string(kept.join("reply-stripped.txt")).unwrap(),
            stripped
        );

        let notes = std::fs::read_to_string(&notes).unwrap();
        assert!(notes.contains("attempt: 1"), "{notes}");
        assert!(notes.contains("structural check: failed"), "{notes}");
        assert!(notes.contains("line 1"), "{notes}");
    }

    /// The kept copies are a rolling window, not an archive: an app left running must not fill a
    /// disk with refused rewrites.
    #[test]
    fn kept_rewrites_are_pruned_to_the_newest() {
        let dir = tempfile::TempDir::new().expect("a temp dir");
        for stamp in 0..5u128 {
            std::fs::create_dir_all(dir.path().join(format!("{stamp:013}-sht20.cpp-attempt1")))
                .unwrap();
        }
        prune_rejected_rewrites(dir.path(), 2);
        let mut names: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        names.sort();
        assert_eq!(names.len(), 2, "{names:?}");
        assert!(names[0].starts_with("0000000000003"), "{names:?}");
        assert!(names[1].starts_with("0000000000004"), "{names:?}");
    }

    /// **A file written from a reply ends with one newline**, whatever padding the fence carried —
    /// otherwise every rewritten component loses its last byte and a trivial change reads as a
    /// whole-file diff.
    #[test]
    fn a_code_block_written_as_a_file_ends_with_one_newline() {
        assert_eq!(
            strip_code_block_as_file("```cpp\nint main() {}\n```"),
            "int main() {}\n"
        );
        assert_eq!(
            strip_code_block_as_file("```cpp\nint main() {}\n\n```"),
            "int main() {}\n",
            "a blank line inside the fence is not part of the file"
        );
        assert_eq!(
            strip_code_block_as_file("int main() {}\n"),
            "int main() {}\n",
            "an unfenced reply is a file too"
        );
        assert_eq!(
            strip_code_block_as_file("```cpp\n```"),
            "",
            "an empty block stays empty rather than becoming a newline"
        );
    }

    #[test]
    fn spire_framework_hints_cover_the_framework() {
        let hints = spire_framework_hints();
        assert!(hints.contains("spire-actor"), "hints: {hints}");
        assert!(hints.contains("spire-core"), "hints: {hints}");
        assert!(hints.contains("spire_send_json"), "hints: {hints}");
        assert!(hints.contains("CandleEmbedder"), "hints: {hints}");
        assert!(hints.contains("declare_dependencies"), "hints: {hints}");
    }

    /// The diagnostics of a **real failing build** of a generated application, verbatim.
    ///
    /// Every part of the structure is here because it was here in the log: the error is reported inside the
    /// **library's** `scheduler.hpp` while the mistake is the spawn call in `main.cpp`, the notes name
    /// the file that carries the fix and say what the compiler expected, and an include chain sits above
    /// each of them. A parser that read only `error:` lines would send a repair at a header the
    /// application may not change.
    const A_REAL_FAILING_BUILD: &str = "\
[1062/1087] Building CXX object esp-idf/main/CMakeFiles/__idf_main.dir/main.cpp.obj
FAILED: esp-idf/main/CMakeFiles/__idf_main.dir/main.cpp.obj
In file included from /tmp/app/main/main.cpp:2:
/tmp/app/library/components/actors/include/scheduler.hpp:63:23: error: no matching function for call to 'app::Sampler::Sampler(spire::ActorRef<app::Reading>&, spire::ActorRef<app::Reading>&)'
In file included from /tmp/app/main/main.cpp:8:
/tmp/app/main/sampler.hpp:23:5: note: candidate: 'app::Sampler::Sampler(spire::ActorRef<app::Reading>, spire::ActorRef<app::Offsets>)'
   23 |     Sampler(spire::ActorRef<app::Reading> air, spire::ActorRef<app::Offsets> offsets)
      |     ^~~~~~~
/tmp/app/main/sampler.hpp:23:72: note:   no known conversion for argument 2 from 'ActorRef<app::Reading>' to 'ActorRef<app::Offsets>'
warning: unused variable 'x' [-Wunused-variable]
ninja: build stopped: subcommand failed.";

    /// A compiler's output, read for the repair pass: errors grouped with their notes, warnings left
    /// alone, and the include chain kept — because the chain is where the fix usually goes.
    #[test]
    fn a_build_s_output_is_read_into_diagnostics_a_repair_can_act_on() {
        let found = group_diagnostics(A_REAL_FAILING_BUILD);
        assert_eq!(found.len(), 1, "{found:#?}");
        let diagnostic = &found[0];
        assert_eq!(
            diagnostic.file, "/tmp/app/library/components/actors/include/scheduler.hpp",
            "the file the compiler blamed, as it printed it"
        );
        assert_eq!(
            diagnostic.related,
            vec![
                "/tmp/app/main/main.cpp".to_string(),
                "/tmp/app/main/sampler.hpp".to_string(),
            ],
            "the include chain and the note's file — the two places the fix could go:\n{diagnostic:#?}"
        );
        assert!(
            diagnostic
                .lines
                .iter()
                .any(|line| line.contains("no known conversion for argument 2")),
            "the note that says what the compiler expected is the repair:\n{diagnostic:#?}"
        );
        assert_eq!(
            diagnostic.lines.len(),
            3,
            "the error and both `note:` lines under it — the notes are the compiler saying what it \
             expected, which is the repair"
        );
        assert!(
            !diagnostic
                .lines
                .iter()
                .any(|line| line.contains("unused variable")),
            "a warning is not a broken build, and a repair for one is a repair nobody asked for"
        );
        assert!(
            diagnostic
                .lines
                .iter()
                .all(|line| !line.contains("^~~~~~~")),
            "a caret diagram is a continuation, not a diagnostic:\n{diagnostic:#?}"
        );
        // **The blamed file first, the call site second.** A syntax error is in the file the compiler
        // named and nowhere else; the chain only decides it when the blamed file is one a repair may not
        // touch — which is what the guard test below is about.
        assert_eq!(
            diagnostic.candidates()[0],
            "/tmp/app/library/components/actors/include/scheduler.hpp"
        );
        assert_eq!(diagnostic.candidates()[1], "/tmp/app/main/main.cpp");
    }

    /// Which of those files a repair may touch: the scaffold's **fill roots**, and nothing else.
    ///
    /// The same rule the fill writes under, and what keeps a repair from rewriting the manifest that
    /// defines the build — or the library the application only consumes. A diagnostic whose every
    /// candidate is outside is dropped here, and that is a report to a person, not a repair.
    #[test]
    fn a_repair_may_only_touch_the_files_the_scaffold_left_open() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(root.join("main")).unwrap();
        std::fs::write(root.join("main/main.cpp"), "// the composition\n").unwrap();
        std::fs::write(root.join("main/sampler.hpp"), "// an actor\n").unwrap();
        std::fs::write(root.join("CMakeLists.txt"), "project(x)\n").unwrap();

        let fill_roots = vec!["main".to_string()];
        let found = group_diagnostics(&format!(
            "{}/main/main.cpp:4:9: error: 'Foo' was not declared in this scope\n\
             {}/CMakeLists.txt:2:1: error: Parse error. Expected \"(\"\n\
             {}/library/components/sps30/include/sps30.hpp:9:2: error: no such file\n",
            root.display(),
            root.display(),
            root.display(),
        ));
        let repairable = repairable_sources(root, &fill_roots, &found);
        assert_eq!(repairable.len(), 1, "{repairable:#?}");
        assert_eq!(repairable[0].0, root.join("main/main.cpp"));
        assert!(
            repairable[0].1[0].lines[0].contains("was not declared"),
            "{repairable:#?}"
        );

        // A diagnostic the compiler *blamed* on a locked file, whose include chain reaches a fillable
        // one: the call site is repaired, and the locked file is not touched.
        let found = group_diagnostics(&format!(
            "In file included from {}/main/sampler.hpp:3:\n\
             {}/library/components/actors/include/scheduler.hpp:63:23: error: no matching function\n",
            root.display(),
            root.display(),
        ));
        let repairable = repairable_sources(root, &fill_roots, &found);
        assert_eq!(
            repairable.len(),
            1,
            "the chain carries it back into `main/`:\n{repairable:#?}"
        );
        assert_eq!(repairable[0].0, root.join("main/sampler.hpp"));

        // Nothing in `main/` to blame: the library owns the mistake, and a person decides.
        let found = group_diagnostics(&format!(
            "{}/library/components/actors/include/actor.hpp:9:2: error: no such file\n",
            root.display()
        ));
        assert!(repairable_sources(root, &fill_roots, &found).is_empty());
    }

    /// The `pm25-reader` repair loop, in one test: an overload-resolution failure whose two files both
    /// live in `main/`.
    ///
    /// A real generated application produced exactly this — `main.cpp` spawned `Power` with a `view`
    /// that is an `ActorRef<Report>`, while `Power`'s constructor wanted `ActorRef<Battery>` — and the
    /// repair rewrote `main.cpp` on every pass, because `repairable_sources` stopped at the first
    /// fillable candidate (the call site, which the include chain reaches before the note). The call
    /// site cannot be made to match a declaration that is itself wrong, so those passes never
    /// converged: 6 compiler lines, then 3, then the same 3 again.
    const PM25_READER_OVERLOAD_MISMATCH: &str = "\
In file included from /tmp/app/main/main.cpp:2:
/tmp/app/library/components/actors/include/scheduler.hpp: In instantiation of 'app::Power* spire::Scheduler::spawn<app::Tick, app::Power>(...)':
/tmp/app/main/main.cpp:31:46:   required from here
/tmp/app/library/components/actors/include/scheduler.hpp:74:23: error: no matching function for call to 'app::Power::Power(spire::ActorRef<app::Report>&)'
In file included from /tmp/app/main/main.cpp:8:
/tmp/app/main/power.hpp:14:14: note: candidate: 'app::Power::Power(spire::ActorRef<app::Battery>)'
/tmp/app/main/power.hpp:14:45: note:   no known conversion for argument 1 from 'ActorRef<app::Report>' to 'ActorRef<app::Battery>'
ninja: build stopped: subcommand failed.";

    #[test]
    fn an_overload_mismatch_repairs_the_call_site_and_the_declaration_both() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(root.join("main")).unwrap();
        std::fs::write(root.join("main/main.cpp"), "// the composition\n").unwrap();
        std::fs::write(root.join("main/power.hpp"), "// an actor\n").unwrap();

        let fill_roots = vec!["main".to_string()];
        let found = group_diagnostics(
            &PM25_READER_OVERLOAD_MISMATCH.replace("/tmp/app", &root.display().to_string()),
        );
        assert_eq!(found.len(), 1, "{found:#?}");
        assert!(
            found[0].is_overload_mismatch(),
            "the structure is what makes this repair reach past the call site:\n{found:#?}"
        );

        let repairable = repairable_sources(root, &fill_roots, &found);
        let paths: Vec<_> = repairable.iter().map(|(path, _)| path.clone()).collect();
        assert!(
            paths.contains(&root.join("main/main.cpp")),
            "the call site is repaired:\n{repairable:#?}"
        );
        assert!(
            paths.contains(&root.join("main/power.hpp")),
            "and so is the declaration the compiler offered — the file the loop never reached:\n{repairable:#?}"
        );
        assert_eq!(
            paths.len(),
            2,
            "and the locked scheduler.hpp does not sneak in:\n{repairable:#?}"
        );
    }

    /// The repair prompt carries the *other* file the compiler named, read-only, so a mismatch that
    /// spans two files can be lined up in one pass.
    #[test]
    fn a_repair_reads_the_other_fillable_file_it_has_to_line_up() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(root.join("main")).unwrap();
        std::fs::write(root.join("main/main.cpp"), "// the composition\n").unwrap();
        std::fs::write(root.join("main/power.hpp"), "// an actor\n").unwrap();

        let fill_roots = vec!["main".to_string()];
        let found = group_diagnostics(
            &PM25_READER_OVERLOAD_MISMATCH.replace("/tmp/app", &root.display().to_string()),
        );

        // Repairing `power.hpp` shows `main.cpp`; repairing `main.cpp` shows `power.hpp`. Never the
        // locked `scheduler.hpp`, which is not fillable at all.
        let for_power = related_sources(root, &fill_roots, &found, &root.join("main/power.hpp"));
        assert_eq!(for_power.len(), 1, "{for_power:#?}");
        assert_eq!(for_power[0].0, "main/main.cpp");
        assert_eq!(for_power[0].1, "// the composition\n");

        let for_main = related_sources(root, &fill_roots, &found, &root.join("main/main.cpp"));
        assert_eq!(for_main.len(), 1, "{for_main:#?}");
        assert_eq!(for_main[0].0, "main/power.hpp");
    }

    #[test]
    fn the_repair_prompt_carries_related_files_as_read_only_context() {
        let prompt = compile_fix_prompt(
            "/tmp/app/main/power.hpp",
            "// an actor\n",
            &["power.hpp:14:14: note:   no known conversion for argument 1".to_string()],
            &[(
                "main/main.cpp".to_string(),
                "// the composition\n".to_string(),
            )],
        );
        assert!(prompt.contains("main/main.cpp"), "{prompt}");
        assert!(prompt.contains("// the composition"), "{prompt}");
        assert!(prompt.contains("Do NOT rewrite these"), "{prompt}");
        // The corrected file is still the only thing asked for.
        assert!(
            prompt.contains("Return ONLY the complete corrected file"),
            "{prompt}"
        );

        // With no related files the prompt is exactly the single-file structure the dashboard flow uses.
        let bare = compile_fix_prompt("/tmp/app/main/power.hpp", "// an actor\n", &[], &[]);
        assert!(!bare.contains("Do NOT rewrite these"), "{bare}");
    }

    /// **A gap is repaired in the file it names**, and two gaps in one file are one rewrite — the write
    /// is per file, so a plan that listed the file twice would have the second answer overwrite the first.
    #[test]
    fn a_composition_gap_is_a_rewrite_of_the_file_it_names() {
        let root = tempfile::tempdir().expect("a temp dir");
        std::fs::create_dir_all(root.path().join("main")).unwrap();
        std::fs::write(root.path().join("main/main.cpp"), "// the wiring\n").unwrap();
        let fill_roots = vec!["main".to_string(), "components".to_string()];

        let seam =
            "main/main.cpp:12 still declares `sen66_handle` as a value-initialised bus handle — \
                    the scaffold's placeholder, not a handle any bus returned."
                .to_string();
        let spawn =
            "main/main.cpp:31 passes (handle, peer) to `hub::Hub`, but its constructor takes \
                     (peer, handle)"
                .to_string();
        let plan = composition_refill_plan(
            root.path(),
            &fill_roots,
            &["main/CMakeLists.txt".to_string()],
            &[seam.clone(), spawn.clone()],
        );

        assert_eq!(plan.unrepaired, Vec::<String>::new(), "{plan:#?}");
        assert_eq!(plan.targets.len(), 1, "one file, one rewrite: {plan:#?}");
        assert_eq!(plan.targets[0].path, root.path().join("main/main.cpp"));
        assert_eq!(
            plan.targets[0].gaps,
            vec![seam, spawn],
            "and both gaps are carried in the order the check reported them"
        );
    }

    /// **`path:line:col` is a location too**, and the column is not mistaken for a line — the same
    /// reading `group_diagnostics` does for a compiler's own output.
    #[test]
    fn a_gap_that_names_a_column_still_names_its_file() {
        let root = tempfile::tempdir().expect("a temp dir");
        std::fs::create_dir_all(root.path().join("main")).unwrap();
        std::fs::write(root.path().join("main/main.cpp"), "// the wiring\n").unwrap();
        let plan = composition_refill_plan(
            root.path(),
            &["main".to_string()],
            &[],
            &["main/main.cpp:9:5 declares `radio::BusHandle radio_handle`".to_string()],
        );
        assert_eq!(plan.targets.len(), 1, "{plan:#?}");
        assert_eq!(plan.targets[0].path, root.path().join("main/main.cpp"));
    }

    /// **The scaffold's entry point is the one structural file a refill may rewrite — and the only one.**
    ///
    /// A finished application locks `main/main.cpp` (`main_wiring_complete`), which is a rule about a
    /// **fill**: a gap in the scaffold's own wiring has no other file it could be written in, and the
    /// refill is the authority that may clear it. Everything else the scaffold locks stays locked,
    /// including the two structural `.cpp` files under `components/` — which is why the predicate is
    /// "directly inside a fill root" and not "a C++ source under one".
    #[test]
    fn the_refill_unlocks_the_scaffolds_source_and_nothing_else() {
        let root = tempfile::tempdir().expect("a temp dir");
        let structural: Vec<String> = [
            // The entry point: structural because the scaffold finished it, and repair's to rewrite.
            "main/main.cpp",
            // Locked, and each for its own reason: the build's, the board's, the compile check's and the
            // host test's, and the design a person owns.
            "main/CMakeLists.txt",
            "main/board.hpp",
            "components/sampler/CMakeLists.txt",
            "components/messages/src/messages_compile_check.cpp",
            "components/messages/test/messages_test.cpp",
            "composition.spire",
        ]
        .iter()
        .map(|path| path.to_string())
        .collect();
        for path in &structural {
            let file = root.path().join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, "// written by the scaffold\n").unwrap();
        }

        // One gap per file, so a single call answers both halves: what moved, and what did not. A gap
        // naming a header or a config is the structure a check would have to report for these to be reached
        // — and none does, which is the point of the second half of the assertion.
        let gaps: Vec<String> = structural
            .iter()
            .map(|path| format!("{path}:3 states one thing, and the tree says another"))
            .collect();
        let plan = composition_refill_plan(
            root.path(),
            &["main".to_string(), "components".to_string()],
            &structural,
            &gaps,
        );

        assert_eq!(
            plan.targets.len(),
            1,
            "one file, and it is the scaffold's own entry point: {plan:#?}"
        );
        assert_eq!(
            plan.targets[0].path,
            root.path().join("main/main.cpp"),
            "the wiring gap is written where the wiring is: {plan:#?}"
        );

        let still_a_persons: Vec<String> = gaps
            .iter()
            .filter(|gap| !gap.starts_with("main/main.cpp:"))
            .cloned()
            .collect();
        assert_eq!(
            plan.unrepaired, still_a_persons,
            "every other locked file keeps its gap, in the order the check reported it: {plan:#?}"
        );

        // A fill root the gap's own directory is not: the entry point is inside *a* root, not any root
        // the caller happens to have written. This is the half that keeps `components/messages/…` shut.
        assert!(!transcribed_source(
            "components/messages/src/messages_compile_check.cpp",
            &["main".to_string(), "components".to_string()]
        ));
        assert!(!transcribed_source("main/board.hpp", &["main".to_string()]));
        assert!(
            !transcribed_source("main/main.cpp", &[]),
            "an empty `fill_roots` is \"no restriction\" for a fill, not a key to every lock"
        );
        assert!(transcribed_source(
            "main/main.cpp",
            &["main".to_string(), "components".to_string()]
        ));
    }

    /// **A gap in a locked file is reported, never rewritten** — the half the entry point does not take
    /// with it.
    ///
    /// The scaffold locks its header along with its source, and the header is the *other side* of the
    /// agreement `spawn_argument_gaps` holds the call site to: an answer free to write it could move the
    /// constructor instead of the call, and make the tree agree by weakening what it agrees with. (The
    /// source itself moved to the repair's side of the lock; that is
    /// [`the_refill_unlocks_the_scaffolds_source_and_nothing_else`]'.)
    #[test]
    fn a_gap_in_a_locked_file_is_reported_rather_than_rewritten() {
        let root = tempfile::tempdir().expect("a temp dir");
        std::fs::create_dir_all(root.path().join("main")).unwrap();
        std::fs::write(root.path().join("main/board.hpp"), "// the board\n").unwrap();
        std::fs::write(root.path().join("main/main.cpp"), "// the wiring\n").unwrap();
        let gap = "main/board.hpp:31 opens `board::open_hub()` with a pin the design does not name"
            .to_string();

        let locked = composition_refill_plan(
            root.path(),
            &["main".to_string()],
            &["main/board.hpp".to_string()],
            std::slice::from_ref(&gap),
        );
        assert!(locked.targets.is_empty(), "nothing to rewrite: {locked:#?}");
        assert_eq!(locked.unrepaired, vec![gap], "and it is not swallowed");

        // A file outside every fill root is the other way a file is not the model's.
        let outside = composition_refill_plan(
            root.path(),
            &["components".to_string()],
            &[],
            &["main/main.cpp:4 opens `spawn<…>` and never closes it".to_string()],
        );
        assert!(outside.targets.is_empty(), "{outside:#?}");
        assert_eq!(outside.unrepaired.len(), 1);
    }

    /// **A gap that names no file is not a rewrite.** "The composition uses no `spire::Actor`" is a fact
    /// about the whole tree: a model asked to add the markers to one file would have to write an
    /// architecture, which is a fill's work and not a repair's — so it comes back for a person, and for a
    /// refusal that says so, rather than for a model turn.
    #[test]
    fn a_composition_gap_that_names_no_file_is_not_a_rewrite() {
        let root = tempfile::tempdir().expect("a temp dir");
        let gaps = vec![
            "the composition was never written: neither `main/` nor `components/` has a source"
                .to_string(),
            "the composition uses no `spire::Actor / spire::Scheduler / spire::Registry`: it was \
             written as something other than the reviewed framework — a bare loop, say — rather than \
             with it"
                .to_string(),
        ];
        let plan = composition_refill_plan(
            root.path(),
            &["main".to_string(), "components".to_string()],
            &[],
            &gaps,
        );
        assert!(
            plan.targets.is_empty(),
            "there is no file to rewrite: {plan:#?}"
        );
        assert_eq!(plan.unrepaired, gaps, "and neither gap is dropped");
    }

    /// The prompt carries **the gaps verbatim**, the design, and the scaffold's copy only when the caller
    /// has one that differs — and it asks for the whole file either way.
    #[test]
    fn the_refill_prompt_carries_the_gaps_the_design_and_the_scaffolds_copy() {
        let gaps = vec!["main/main.cpp:12 still declares `sen66_handle`".to_string()];
        let prompt = composition_refill_prompt(
            "main/main.cpp",
            "// the fill's wiring\n",
            &gaps,
            Some("framework: actors\nunits:\n  - id: sen66\n"),
            Some("// the scaffold's wiring\n"),
        );
        assert!(
            prompt.contains("main/main.cpp:12 still declares"),
            "{prompt}"
        );
        assert!(prompt.contains("framework: actors"), "{prompt}");
        assert!(prompt.contains("// the scaffold's wiring"), "{prompt}");
        assert!(prompt.contains("// the fill's wiring"), "{prompt}");
        assert!(
            prompt.contains("Return ONLY the complete corrected file"),
            "{prompt}"
        );

        // No design and no differing scaffold copy: neither section appears, so the prompt claims nothing
        // about files it was not given.
        let bare =
            composition_refill_prompt("main/main.cpp", "// as it stands\n", &gaps, None, None);
        assert!(!bare.contains("composition.spire"), "{bare}");
        assert!(!bare.contains("What the scaffold wrote"), "{bare}");
        assert!(!bare.contains("not so you can restore the file"), "{bare}");
    }
}
