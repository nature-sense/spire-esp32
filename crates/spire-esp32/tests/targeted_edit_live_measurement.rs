// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! Measure what a targeted edit costs versus a whole-file rewrite, **against the real
//! model**, using the provider's own `usage` rather than a characters-divided-by-four
//! estimate.
//!
//! The unit tests prove the two prompts have the structures they should and that the splice
//! primitive rewrites one node. What they cannot show is what the endpoint *bills* for
//! each — and that is the number the targeted-edit bet is made on. So this builds the two
//! prompts the coordinator builds, sends both through `LlmActor::complete_prompt_with_usage`
//! (the same `complete` the app uses, not a reimplementation), and prints the real
//! `prompt_tokens` / `completion_tokens` for each, then splices the targeted answer through
//! `edit_and_render` and reports the diff.
//!
//! Gated like `llm_endpoint_live_test`: `#[ignore]` so a plain `cargo test` never spends a
//! real call, and a missing key skips rather than fails. `SPIRE_APP_NAME=spire-esp32`
//! points a test binary at the app's own config directory:
//!
//! ```text
//! SPIRE_APP_NAME=spire-esp32 cargo test -p spire-esp32 \
//!     --test targeted_edit_live_measurement -- --ignored --nocapture
//! ```
//!
//! Point it at a real file instead of the built-in fixture with `SPIRE_LIVE_FILE`,
//! `SPIRE_LIVE_LINE`, `SPIRE_LIVE_COL` (1-based) and `SPIRE_LIVE_WARNING`.

use spire_core::subsystems::llm::llm::LlmUsage;
use spire_core::subsystems::llm::llm::{LlmActor, LlmModelRole};
use spire_esp32::build::autofix::{
    run_autofix_inner, AutofixDriver, Diagnostic, ErrorsByFile, WarningsByFile,
};
use spire_esp32::build::generic_helpers::{
    estimate_tokens, is_code_free, strip_code_block_as_file, strip_code_fences,
    warning_edit_prompt, warning_fix_prompt,
};
use spire_esp32::build::targeted_edit::{edit_and_render, locate_node};
use std::path::Path;
use std::sync::Mutex;

/// A believable component module (~70 lines) with one unmistakable dead store in the
/// middle. Real enough that the whole-file prompt dwarfs the node prompt the way a real
/// component does, small enough that a live run is one cheap completion per mode.
const FIXTURE: &str = r#"#include "sensor_hub.h"

#include <cstdint>
#include <cstring>

namespace naturesense {
namespace hub {

namespace {

constexpr std::size_t kSampleBytes = 64;
constexpr std::uint16_t kMaxPm = 1000;

std::uint16_t clamp_pm(std::uint16_t raw) {
    if (raw > kMaxPm) {
        return kMaxPm;
    }
    return raw;
}

std::uint32_t hash_bytes(const void *data, std::size_t len) {
    const auto *bytes = static_cast<const std::uint8_t *>(data);
    std::uint32_t h = 2166136261u;
    for (std::size_t i = 0; i < len; ++i) {
        h ^= bytes[i];
        h *= 16777619u;
    }
    return h;
}

}  // namespace

bool SensorHub::poll(RawSample &out) {
    int dead = 2;
    if (!transport_.read(&out, sizeof(out))) {
        return false;
    }
    out.pm1 = clamp_pm(out.pm1);
    out.pm25 = clamp_pm(out.pm25);
    out.pm10 = clamp_pm(out.pm10);
    const std::uint32_t digest = hash_bytes(&out, kSampleBytes);
    if (digest == last_digest_) {
        return false;
    }
    last_digest_ = digest;
    return true;
}

bool SensorHub::configure(std::uint8_t interval_s) {
    if (interval_s == 0) {
        return false;
    }
    interval_s_ = interval_s;
    return transport_.write(Command::SetInterval, interval_s);
}

bool SensorHub::start() {
    if (!transport_.open()) {
        return false;
    }
    return configure(kDefaultInterval);
}

void SensorHub::stop() {
    transport_.write(Command::Stop, 0);
    transport_.close();
}

}  // namespace hub
}  // namespace naturesense
"#;

const DEFAULT_WARNING: &str =
    "warning: Value stored to 'dead' is never read [clang-analyzer-deadcode.DeadStores]";

/// The harness's own scaffolding, checked without touching the network: the fixture's dead
/// store resolves to a span, the edit prompt carries that node, and deleting it renders a
/// file with the line gone. A plain `cargo test` runs this; the live test is `#[ignore]`.
#[test]
fn fixture_scaffolding_resolves_the_dead_store() {
    let (line, col) = dead_store_position(FIXTURE).expect("fixture has a dead store");
    assert_eq!(col, 9, "points at the name `dead`, 1-based");
    let (line0, col0) = (line - 1, col - 1);

    let span = locate_node(FIXTURE, line0, col0).expect("a declaration contains the position");
    assert_eq!(
        &FIXTURE[span.start_byte..span.end_byte],
        "int dead = 2;",
        "the located unit is exactly the dead store"
    );

    let edit_prompt = warning_edit_prompt(
        "components/sensor_hub/sensor_hub.cpp",
        line as u64,
        col as u64,
        &FIXTURE[span.start_byte..span.end_byte],
        DEFAULT_WARNING,
    );
    assert!(edit_prompt.contains("int dead = 2;"));
    assert!(
        edit_prompt.contains(&format!("line {line}, column {col}")),
        "the prompt names the 1-based position: {edit_prompt}"
    );

    let edited = edit_and_render(FIXTURE, line0, col0, "").expect("deleting it still parses");
    assert!(!edited.contains("int dead"), "the store is gone: {edited}");
    let (removed, _added) = changed_lines(FIXTURE, &edited);
    assert_eq!(removed, 1, "exactly one line removed");
}

/// `percent_saved` never divides by zero.
#[test]
fn percent_saved_guards_zero() {
    assert_eq!(percent_saved(0, 0), 0);
    assert_eq!(percent_saved(100, 25), 75);
}

#[ignore = "live model: sends real completions — run explicitly with `--ignored`"]
#[tokio::test]
async fn targeted_edit_costs_less_than_a_whole_file_rewrite_on_the_real_model() {
    // ── The gate: same as the other live tests, so `--ignored` on a machine with no key skips ──
    let configs = spire_core::config::resolve_llm_configs();
    if configs.base.api_key.is_empty() {
        eprintln!(
            "skipped: no deepseek.api_key in {}\n             A test binary is not named `spire-esp32`, so `SPIRE_APP_NAME=spire-esp32`\n             points this at the app's own config dir.",
            spire_core::config::llm_profiles_path().display()
        );
        return;
    }

    let (path, source, line1, col1, warning) = scenario();
    let (line0, col0) = ((line1 - 1) as usize, (col1 - 1) as usize);
    let span = locate_node(&source, line0, col0)
        .unwrap_or_else(|| panic!("no unit contains {line1}:{col1} in {path}"));
    let node = &source[span.start_byte..span.end_byte];

    // The two prompts, exactly as the coordinator builds them for each mode.
    let whole_prompt = warning_fix_prompt(&path, &source, std::slice::from_ref(&warning));
    let edit_prompt = warning_edit_prompt(&path, line1, col1, node, &warning);

    eprintln!(
        "live endpoint: {}\n  coding={} at {}\n  base={} at {}",
        configs.coding.api_url,
        configs.coding.model,
        configs.coding.api_url,
        configs.base.model,
        configs.base.api_url
    );
    eprintln!(
        "scenario: {path} ({} lines) · node at {line1}:{col1} `{}`\n  warning: {warning}",
        source.lines().count(),
        preview(node)
    );

    let actor = LlmActor::new(configs);

    // ── Whole-file: the model must re-emit the file ──
    let whole = actor
        .complete_prompt_with_usage(&whole_prompt, LlmModelRole::Coding)
        .await
        .expect("whole-file completion failed");
    let whole_answer = strip_code_fences(&whole.text);
    eprintln!(
        "whole-file  prompt={} completion={} total={}  (reply: {} chars)",
        whole.usage.prompt_tokens,
        whole.usage.completion_tokens,
        whole.usage.total(),
        whole_answer.chars().count()
    );

    // ── Targeted: the model returns just the node ──
    let edit = actor
        .complete_prompt_with_usage(&edit_prompt, LlmModelRole::Coding)
        .await
        .expect("targeted completion failed");
    let edit_answer = strip_code_fences(&edit.text);
    eprintln!(
        "targeted    prompt={} completion={} total={}  (reply: {} chars)",
        edit.usage.prompt_tokens,
        edit.usage.completion_tokens,
        edit.usage.total(),
        edit_answer.chars().count()
    );

    // ── The splice: does the targeted answer actually apply? ──
    //
    // The app never splices the raw answer: `propose_warning_edit_for` collapses a reply
    // that carries no code (`// dead`, or the empty block the prompt asks for) to `""`, and
    // the splice reads that as "delete this node". Mirroring it here is the difference
    // between measuring the product's behaviour and measuring one the product doesn't have.
    let replacement = if is_code_free(&edit_answer) {
        String::new()
    } else {
        edit_answer.clone()
    };
    if !edit_answer.is_empty() && replacement.is_empty() {
        eprintln!("normalise   reply carries no code -> deletion");
    }
    match edit_and_render(&source, line0, col0, &replacement) {
        Some(edited) if edited == source => {
            // Parsed, but changed nothing: the model echoed the node back. The tokens above
            // are still real, but there is no fix to measure — call it out rather than
            // print a reassuring "-0/+0".
            eprintln!(
                "splice      NO-OP — the model returned the node unchanged (raw: {:?})",
                edit_answer
            );
        }
        Some(edited) => {
            let (removed, added) = changed_lines(&source, &edited);
            let what = if replacement.is_empty() {
                "deleted"
            } else {
                "replaced"
            };
            eprintln!(
                "splice      ok · {what} the node · -{removed}/+{added} line(s), {} bytes -> {}",
                source.len(),
                edited.len()
            );
            for line in diff_hunk(&source, &edited).lines() {
                eprintln!("            {line}");
            }
        }
        None => {
            // Not a failure of the measurement — a finding about the prompt. Print the raw
            // answer so the next tightening of `warning_edit_prompt` has something to read.
            eprintln!(
                "splice      REFUSED (the answer did not parse as a replacement)\n  raw: {:?}",
                edit_answer
            );
        }
    }

    eprintln!(
        "savings     prompt {}% · completion {}%  (chars/4 estimate for the file: {})",
        percent_saved(whole.usage.prompt_tokens, edit.usage.prompt_tokens),
        percent_saved(whole.usage.completion_tokens, edit.usage.completion_tokens),
        estimate_tokens(&source)
    );

    // ── The claim under test, now on real counts ──
    assert!(
        whole.usage.total() > 0 && edit.usage.total() > 0,
        "the provider did not report usage: whole={:?} edit={:?}",
        whole.usage,
        edit.usage
    );
    assert!(
        edit.usage.prompt_tokens < whole.usage.prompt_tokens,
        "targeted prompt should be smaller: edit={} whole={}",
        edit.usage.prompt_tokens,
        whole.usage.prompt_tokens
    );
    assert!(
        edit.usage.completion_tokens < whole.usage.completion_tokens,
        "targeted completion should be smaller: edit={} whole={}",
        edit.usage.completion_tokens,
        whole.usage.completion_tokens
    );
}

/// The whole loop, on the real model.
///
/// `run_autofix_inner` is the product's Fix & Verify spine, and this drives it the way the
/// coordinator does: the prompt comes from `warning_edit_prompt`, the answer goes through the
/// same `strip_code_block_as_file` + `is_code_free` normalisation, the splice writes the file,
/// the round gate decides whether to keep it, and the report carries what the call cost.
///
/// The analyzer is what is scripted — the build and the lint are not run, because compiling an
/// ESP-IDF project would measure the toolchain rather than the editing path. Everything between
/// the diagnostics and the bytes on disk is the real code.
#[ignore]
#[tokio::test]
async fn the_real_model_fixes_a_warning_through_the_whole_loop() {
    let configs = spire_core::config::resolve_llm_configs();
    if configs.base.api_key.is_empty() {
        eprintln!(
            "skipped: no api key in {} (SPIRE_APP_NAME=spire-esp32 points a test binary at the \
             app's config dir)",
            spire_core::config::llm_profiles_path().display()
        );
        return;
    }

    let (name, source, line, col, warning) = scenario();
    let span = locate_node(&source, (line - 1) as usize, (col - 1) as usize)
        .unwrap_or_else(|| panic!("no unit contains {line}:{col} in {name}"));
    let node = source[span.start_byte..span.end_byte].to_string();

    // The loop writes to the file it is given, so it gets a copy: a measurement must never
    // edit the component it is measured on.
    let tmp = tempfile::tempdir().expect("temp dir");
    let file = tmp.path().join("component.cpp");
    std::fs::write(&file, &source).expect("write the working copy");

    let mut warnings = WarningsByFile::new();
    warnings.insert(
        "component.cpp".to_string(),
        vec![Diagnostic {
            message: warning.clone(),
            line: Some(line),
            column: Some(col),
        }],
    );

    eprintln!(
        "loop: {name} ({} lines) · node at {line}:{col} `{}` · endpoint {}",
        source.lines().count(),
        preview(&node),
        configs.coding.api_url
    );

    let driver = LoopDriver {
        llm: LlmActor::new(configs),
        warnings: Mutex::new(warnings),
        calls: Mutex::new(Vec::new()),
    };
    let report = run_autofix_inner(&driver, &[tmp.path().to_path_buf()], 5, true).await;
    let calls = driver.calls.lock().unwrap().clone();
    let written = std::fs::read_to_string(&file).expect("the working copy is still there");

    for (i, call) in calls.iter().enumerate() {
        eprintln!(
            "call {}:     prompt={} completion={} · answer {} chars · {}",
            i + 1,
            call.prompt_tokens,
            call.completion_tokens,
            call.chars,
            if call.deleted {
                "deletion"
            } else {
                "replacement"
            }
        );
    }
    eprintln!("bytes:      {} -> {}", source.len(), written.len());
    eprintln!("{}", report.summary());

    // ── What the loop is supposed to have done ──
    assert!(report.success, "{report:?}");
    assert_eq!(report.warning_rounds, 1, "{report:?}");
    assert_eq!(
        report.warnings_fixed,
        vec!["component.cpp".to_string()],
        "{report:?}"
    );
    // One call: the targeted answer was applied, so the whole-file fallback never ran.
    assert_eq!(
        calls.len(),
        1,
        "the whole-file path must not be reached: {calls:?}"
    );
    // The report's token count is the provider's own, not a chars/4 estimate over the prompt.
    assert_eq!(report.prompt_tokens_estimate as u64, calls[0].prompt_tokens);
    assert_eq!(
        report.completion_tokens_estimate as u64,
        calls[0].completion_tokens
    );
    assert!(
        calls[0].prompt_tokens > 0 && calls[0].completion_tokens > 0,
        "the provider reported no usage: {calls:?}"
    );
    // A dead store is removed, not rewritten, and `is_code_free` is what makes the model's
    // comment-structured answer count as the removal it means.
    assert!(
        calls[0].deleted,
        "the model answered with code instead of a deletion — the prompt, not the splice, is \
         what needs looking at here"
    );
    assert_ne!(written, source, "the loop reported a fix it did not write");
    let statement = node.lines().next().unwrap_or("").trim();
    assert!(
        !written.contains(statement),
        "the node is still in the file: {written:?}"
    );
}

/// The file, position and warning to measure. Defaults to the built-in fixture; every
/// part can be overridden by env so a real component can be measured without editing code.
fn scenario() -> (String, String, u64, u64, String) {
    let warning =
        std::env::var("SPIRE_LIVE_WARNING").unwrap_or_else(|_| DEFAULT_WARNING.to_string());
    match std::env::var("SPIRE_LIVE_FILE") {
        Ok(path) => {
            let source = std::fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("cannot read SPIRE_LIVE_FILE {path}: {e}"));
            let line = env_num("SPIRE_LIVE_LINE", &path);
            let col = env_num("SPIRE_LIVE_COL", &path);
            (path, source, line, col, warning)
        }
        Err(_) => {
            let source = FIXTURE.to_string();
            let (line, col) =
                dead_store_position(&source).expect("the fixture must contain its dead store");
            let path = "components/sensor_hub/sensor_hub.cpp".to_string();
            (path, source, line as u64, col as u64, warning)
        }
    }
}

/// A required 1-based env number, or a panic naming the variable.
fn env_num(key: &str, path: &str) -> u64 {
    std::env::var(key)
        .unwrap_or_else(|_| panic!("{key} is required with SPIRE_LIVE_FILE ({path})"))
        .parse()
        .unwrap_or_else(|_| panic!("{key} must be a number"))
}

/// 1-based `(line, column)` of the fixture's `int dead = 2;`, pointing at the name.
fn dead_store_position(source: &str) -> Option<(usize, usize)> {
    source.lines().enumerate().find_map(|(i, line)| {
        line.find("int dead = 2;")
            .map(|at| (i + 1, at + "int ".len() + 1))
    })
}

/// `100 * (whole - edit) / whole`, guarding a zero denominator.
fn percent_saved(whole: u64, edit: u64) -> u64 {
    if whole == 0 {
        return 0;
    }
    (whole.saturating_sub(edit) * 100) / whole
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

/// Lines removed/added between two texts, by trimming the common head and tail. Exact for a
/// single-node edit, where nothing moves or reorders.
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

/// The changed hunk as unified-diff lines (`-` removed, `+` added), which for a targeted
/// edit is the one node and nothing else — the evidence that the edit stayed in its node.
fn diff_hunk(original: &str, edited: &str) -> String {
    let a: Vec<&str> = original.lines().collect();
    let b: Vec<&str> = edited.lines().collect();
    let prefix = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let suffix = a
        .iter()
        .rev()
        .zip(b.iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let a_end = a.len().saturating_sub(suffix).max(prefix);
    let b_end = b.len().saturating_sub(suffix).max(prefix);
    let mut out = String::new();
    for line in &a[prefix..a_end] {
        out.push_str(&format!("- {line}\n"));
    }
    for line in &b[prefix..b_end] {
        out.push_str(&format!("+ {line}\n"));
    }
    out
}

/// The real model behind the loop's driver seam, with the analyzer scripted.
struct LoopDriver {
    llm: LlmActor,
    /// What the tools would report: the warning before the fix. `rebuild` is the re-measure
    /// after it, which finds nothing — the same "build, then lint" the coordinator performs.
    warnings: Mutex<WarningsByFile>,
    /// One entry per completion the loop asked for.
    calls: Mutex<Vec<Call>>,
}

/// What one completion cost, and what structure the answer had.
#[derive(Debug, Clone)]
struct Call {
    prompt_tokens: u64,
    completion_tokens: u64,
    /// The answer's size after fencing, for comparison with `completion_tokens`.
    chars: usize,
    /// True when the answer carried no code, so the loop spliced a deletion of the node.
    deleted: bool,
}

#[async_trait::async_trait]
impl AutofixDriver for LoopDriver {
    async fn errors(&self) -> ErrorsByFile {
        ErrorsByFile::new()
    }

    async fn propose(&self, _file: &str, _path: &Path) -> Option<String> {
        // Declining rather than answering keeps the whole-file path out of the measurement:
        // a targeted miss then fails the test instead of hiding inside a full rewrite.
        None
    }

    async fn rebuild(&self) -> ErrorsByFile {
        // The fix landed, so the re-measure reports nothing.
        self.warnings.lock().unwrap().clear();
        ErrorsByFile::new()
    }

    async fn lint(&self) -> usize {
        self.warnings.lock().unwrap().values().map(Vec::len).sum()
    }

    async fn warnings(&self) -> WarningsByFile {
        self.warnings.lock().unwrap().clone()
    }

    async fn propose_warning_fix(
        &self,
        _file: &str,
        _path: &Path,
        _warnings: &[String],
    ) -> Option<(String, LlmUsage)> {
        None
    }

    async fn propose_warning_edit(
        &self,
        _file: &str,
        path: &Path,
        line: u64,
        column: u64,
        node: &str,
        warning: &str,
    ) -> Option<(String, LlmUsage)> {
        // The coordinator's own structure, minus the actor plumbing: build the prompt, strip the
        // fence, collapse a code-free answer to `""` (a deletion), hand back the server's usage.
        let prompt = warning_edit_prompt(&path.to_string_lossy(), line, column, node, warning);
        let completion = self
            .llm
            .complete_prompt_with_usage(&prompt, LlmModelRole::Coding)
            .await
            .ok()?;
        let answer = strip_code_block_as_file(&completion.text);
        let deleted = is_code_free(&answer);
        self.calls.lock().unwrap().push(Call {
            prompt_tokens: completion.usage.prompt_tokens,
            completion_tokens: completion.usage.completion_tokens,
            chars: answer.chars().count(),
            deleted,
        });
        Some((
            if deleted { String::new() } else { answer },
            completion.usage,
        ))
    }
}
