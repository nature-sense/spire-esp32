// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! Autonomous compile → fix → recompile loop behind the UI's **Fix & Verify**.
//!
//! C/C++ has no reliable toolchain auto-fixer (`clang-tidy` is not part of the
//! cross toolchains), so a fix is an LLM whole-file rewrite. That makes
//! unattended application only acceptable if it is *verified* and *reversible*,
//! which is exactly what this module guarantees:
//!
//! * only **compile errors** are fixed — warnings are reported, never rewritten;
//! * every write is followed by a **rebuild**, and a file whose error count did
//!   not go down is **restored byte-for-byte** to its pre-run content;
//! * each file is tried at most once (no oscillation), the run is capped, and the
//!   result is an honest report of what remains.
//!
//! The loop is deliberately actor-free: it talks to an [`AutofixDriver`], so it
//! can be tested exhaustively with a fake driver (see the tests below) while the
//! coordinator plugs in the real LLM + build actors.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::modify::{run_modify_loop, ChangeTarget, ModifyDriver, Observation};
use spire_core::subsystems::llm::llm::LlmUsage;

/// One diagnostic the build recorded, with the position the compiler reported when it
/// had one. `line` and `column` are **1-based** (the compiler's convention); the AST
/// primitives take 0-based positions, so that conversion belongs at the call site.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Diagnostic {
    pub message: String,
    pub line: Option<u64>,
    pub column: Option<u64>,
}

impl Diagnostic {
    /// The 1-based `(line, column)` when the compiler named both. The AST edit
    /// primitives take 0-based positions, so callers subtract one at the point of use.
    pub fn position(&self) -> Option<(u64, u64)> {
        match (self.line, self.column) {
            (Some(line), Some(column)) => Some((line, column)),
            _ => None,
        }
    }
}

/// Diagnostics currently recorded for a file, keyed by that file.
pub type ErrorsByFile = BTreeMap<String, Vec<Diagnostic>>;

/// A raw diagnostic as recorded in the project graph.
pub struct RawDiagnostic {
    pub build_type: String,
    pub severity: String,
    pub file: String,
    pub message: String,
    /// 1-based, when the compiler named a position.
    pub line: Option<u64>,
    pub column: Option<u64>,
}

/// Group the loop's input: **only compile errors from the build qualify**.
///
/// The graph also holds diagnostics from other kinds (lint, fix, analyze). Those
/// are not compile errors and must never be treated as fixable source problems:
/// a stale lint pass had left hundreds of `file not found` entries for other
/// platforms' sources, which made "Fix & Verify" claim errors on files the
/// current build never compiles. Build diagnostics are superseded on every build,
/// so this set is always the current platform's real errors.
pub fn build_errors_from(diags: &[RawDiagnostic]) -> ErrorsByFile {
    let mut out = ErrorsByFile::new();
    for d in diags {
        if d.build_type != "build" || d.severity != "error" {
            continue;
        }
        let message = d.message.trim();
        if d.file.is_empty() || message.is_empty() {
            continue;
        }
        out.entry(d.file.to_string()).or_default().push(Diagnostic {
            message: message.to_string(),
            line: d.line,
            column: d.column,
        });
    }
    out
}

/// The error set a run may act on: a build that exited clean has **no** compile errors, whatever
/// the graph still holds.
///
/// The graph supersedes an old run's diagnostics on the next run (the build manager's
/// `clear_previous_diagnostics`), but that step can miss a node — a stale record whose file spelling
/// no longer matches, or one recorded before the source was fixed. Trusting those nodes made
/// "Fix & Verify" report errors on a tree that had just compiled: `build_ok == true`, yet
/// `errors_before` counted two pre-fix `ble_link.cpp` findings that outlived the fix and a clean
/// `ninja all`. The process's exit cannot be stale, so it overrides the graph when it is clean.
pub fn errors_matching_build(build_ok: Option<bool>, errors: ErrorsByFile) -> ErrorsByFile {
    if build_ok == Some(true) {
        ErrorsByFile::new()
    } else {
        errors
    }
}

/// Warning lines grouped by file (same structure as [`ErrorsByFile`]).
pub type WarningsByFile = ErrorsByFile;

/// Warning tags that are mechanically safe to fix automatically.
///
/// Only dead stores / dead initialisations / unused values / self-assignments
/// qualify: removing them cannot change behaviour. Everything else the tools
/// report (`core.*` analyser findings such as null dereferences, `-Wsign-compare`,
/// `-Wformat`, …) needs human judgement, so those warnings are REPORTED and never
/// rewritten.
pub const SAFE_WARNING_TAGS: &[&str] = &[
    "deadcode.DeadStores",
    "deadcode.DeadInitialization",
    "-Wunused-variable",
    "-Wunused-but-set-variable",
    "-Wunused-parameter",
    "-Wunused-value",
    "-Wunused-local-typedef",
    "-Wself-assign",
];

/// True when a warning can be fixed without changing behaviour.
pub fn warning_is_safe(message: &str) -> bool {
    SAFE_WARNING_TAGS.iter().any(|tag| message.contains(tag))
}

/// Warning diagnostics grouped by file (both compiler `-W…` warnings and analyser
/// findings are recorded with `severity = "warning"`).
pub fn warnings_from(diags: &[RawDiagnostic]) -> WarningsByFile {
    let mut out = WarningsByFile::new();
    for d in diags {
        if d.severity != "warning" {
            continue;
        }
        let message = d.message.trim();
        if d.file.is_empty() || message.is_empty() {
            continue;
        }
        out.entry(d.file.to_string()).or_default().push(Diagnostic {
            message: message.to_string(),
            line: d.line,
            column: d.column,
        });
    }
    out
}

/// The subset of `warnings` that may be fixed automatically.
pub fn safe_warnings(warnings: &WarningsByFile) -> WarningsByFile {
    warnings
        .iter()
        .filter_map(|(file, lines)| {
            let safe: Vec<Diagnostic> = lines
                .iter()
                .filter(|d| warning_is_safe(&d.message))
                .cloned()
                .collect();
            if safe.is_empty() {
                None
            } else {
                Some((file.clone(), safe))
            }
        })
        .collect()
}

/// The subset that must be left to a human (reported, never rewritten).
pub fn held_warnings(warnings: &WarningsByFile) -> WarningsByFile {
    warnings
        .iter()
        .filter_map(|(file, lines)| {
            let held: Vec<Diagnostic> = lines
                .iter()
                .filter(|d| !warning_is_safe(&d.message))
                .cloned()
                .collect();
            if held.is_empty() {
                None
            } else {
                Some((file.clone(), held))
            }
        })
        .collect()
}

/// Flatten a per-file map into readable `file: line` entries.
fn flatten(warnings: &WarningsByFile) -> Vec<String> {
    warnings
        .iter()
        .flat_map(|(file, lines)| lines.iter().map(move |d| format!("{file}: {}", d.message)))
        .collect()
}

#[derive(Debug, Clone, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutofixReport {
    /// True when the project compiled with zero errors at the end.
    pub success: bool,
    /// Rounds that actually applied at least one fix.
    pub rounds: usize,
    /// Files whose error count went down and stayed down.
    pub files_fixed: Vec<String>,
    /// Files whose fix failed to reduce the errors, and were rolled back.
    pub files_reverted: Vec<String>,
    /// Files the loop could not attempt (no proposal / unreadable / unwritable).
    pub files_skipped: Vec<String>,
    pub errors_before: usize,
    pub errors_after: usize,
    /// Analyzer warnings remaining after the final lint pass.
    pub warnings_after: usize,
    /// Rounds spent on the safe-warning phase.
    pub warning_rounds: usize,
    /// Files whose automatic warning fix was kept.
    pub warnings_fixed: Vec<String>,
    /// Files whose warning fix was rolled back.
    pub warnings_reverted: Vec<String>,
    /// Safely-fixable warnings present when the warning phase started.
    pub safe_warnings_before: usize,
    /// Safely-fixable warnings still present at the end.
    pub safe_warnings_after: usize,
    /// Warnings deliberately left for review (not safe to auto-fix).
    pub warnings_held: Vec<String>,
    /// Estimated prompt tokens sent to the model (chars ÷ 4, until the provider reports
    /// usage).
    pub prompt_tokens_estimate: usize,
    /// Estimated completion tokens the model returned (same stopgap).
    pub completion_tokens_estimate: usize,
    /// Built executable, when the final build succeeded and it can be named.
    pub artifact: Option<String>,
    /// The exit of the last build the loop ran: `Some(true)` completed, `Some(false)` failed, `None`
    /// when the host reported none.
    ///
    /// `success` alone cannot say this, and the two are not the same claim. `success` is
    /// `errors_after == 0`, and a build that fails **before it reads a source file** leaves no
    /// diagnostic for that count to see — a missing toolchain, a tree that has never been
    /// configured, or the wrong invocation (`cmake --build` where `idf.py build` was wanted) all
    /// fail in milliseconds naming no file. Zero errors is then what "never compiled" looks like
    /// too, which is how a run with no `build/` directory anywhere reported compiles-clean.
    pub build_ok: Option<bool>,
    /// Platform the run was verified against; None when it could not be resolved
    /// (the build then used whichever directory discovery returned).
    pub platform: Option<String>,
    /// Human-readable trace of what the loop did, line by line.
    pub log: Vec<String>,
}

impl AutofixReport {
    /// Short, human summary for the UI's result pane.
    pub fn summary(&self) -> String {
        let mut out = String::new();
        out.push_str("Fix & Verify: build → fix errors → lint → fix warnings → verify\n");
        out.push_str(&format!(
            "errors:   {} → {}\n",
            self.errors_before, self.errors_after
        ));
        out.push_str(&format!(
            "warnings: {} safely-fixable → {} · {} left for review\n",
            self.safe_warnings_before,
            self.safe_warnings_after,
            self.warnings_held.len()
        ));
        out.push_str(&format!(
            "rounds:   {} error · {} warning\n",
            self.rounds, self.warning_rounds
        ));
        out.push_str(&format!(
            "tokens:   ~{} prompt + ~{} completion (the provider's usage where it reports one, \
             else a chars/4 estimate)\n",
            self.prompt_tokens_estimate, self.completion_tokens_estimate
        ));
        out.push_str(&match &self.platform {
            Some(platform) => format!("platform: {platform}\n"),
            None => "platform: none selected — the build used the discovered build directory\n"
                .to_string(),
        });
        match (self.build_ok, &self.artifact) {
            // The build's own exit comes first: it is the only line that explains a run with
            // nothing to fix, and printing `built:` alone would read as if the tree simply had no
            // output to name.
            (Some(false), _) => out.push_str(
                "build:    failed — the build itself did not complete, so no compiler error was \
                 reported (see the build output)\n",
            ),
            (_, Some(artifact)) => out.push_str(&format!("built:    {artifact}\n")),
            (_, None) => out.push_str("built:    no artifact (the build did not succeed)\n"),
        }
        if !self.files_fixed.is_empty() {
            out.push_str(&format!(
                "error fixes kept:\n  {}\n",
                self.files_fixed.join("\n  ")
            ));
        }
        if !self.files_reverted.is_empty() {
            out.push_str(&format!(
                "error fixes reverted (no net gain):\n  {}\n",
                self.files_reverted.join("\n  ")
            ));
        }
        if !self.warnings_fixed.is_empty() {
            out.push_str(&format!(
                "warning fixes kept:\n  {}\n",
                self.warnings_fixed.join("\n  ")
            ));
        }
        if !self.warnings_reverted.is_empty() {
            out.push_str(&format!(
                "warning fixes reverted:\n  {}\n",
                self.warnings_reverted.join("\n  ")
            ));
        }
        if !self.warnings_held.is_empty() {
            out.push_str("warnings left for review (not safe to auto-fix):\n");
            for entry in &self.warnings_held {
                out.push_str(&format!("  {entry}\n"));
            }
        }
        if self.rounds == 0 && self.errors_before > 0 && !self.files_skipped.is_empty() {
            out.push_str(&format!(
                "nothing was written: {} file(s) had no usable rewrite (see the trace below).\n",
                self.files_skipped.len()
            ));
        }
        if !self.log.is_empty() {
            out.push_str("--- trace ---\n");
            out.push_str(&self.log.join("\n"));
            out.push('\n');
        }
        if !self.success {
            // Two different failures read the same in `errors_after`, and only one of them is about
            // the code: a build that never completed has nothing for a person to fix in a file.
            if self.errors_after == 0 {
                out.push_str(
                    "Result: the build did not complete — no compiler error was reported, so there \
                     was nothing to fix; see the build output.",
                );
            } else {
                out.push_str(&format!(
                    "Result: {} error(s) still reported — see the Build tab for the files that need attention.",
                    self.errors_after
                ));
            }
        } else if self.safe_warnings_after == 0 && self.warnings_held.is_empty() {
            out.push_str("Result: clean — no errors, no warnings.");
        } else {
            out.push_str(&format!(
                "Result: compiles cleanly. {} warning(s) left for review.",
                self.warnings_held.len()
            ));
        }
        out
    }
}

/// What the loop needs from its host: the coordinator implements this with the
/// real actors, tests implement it with canned answers.
#[async_trait::async_trait]
pub trait AutofixDriver: Send + Sync {
    /// Error diagnostics currently recorded for the project, grouped by file.
    async fn errors(&self) -> ErrorsByFile;
    /// The exit of the most recent build this driver ran, `None` when it reported none.
    ///
    /// [`Self::errors`] answers "which error diagnostics the graph holds", but a graph can still
    /// carry an **older run's** nodes when the supersede step missed one (a stale record whose file
    /// spelling no longer matches, or a run recorded before the source was fixed). A build that
    /// exited clean has no compile errors *by definition*, and that exit cannot be stale, so it is
    /// the authority. The default `None` leaves the graph alone, keeping the meaning of any
    /// implementation that predates this method.
    fn build_ok(&self) -> Option<bool> {
        None
    }
    /// A complete replacement for the file at `path` (None when the model has
    /// nothing). `file` is the raw diagnostic key the errors are recorded under,
    /// which may be relative to the build directory while `path` is resolved.
    async fn propose(&self, file: &str, path: &Path) -> Option<String>;
    /// Recompile, then return the freshly recorded errors.
    async fn rebuild(&self) -> ErrorsByFile;
    /// Run the linter once, returning the number of warnings it reports.
    async fn lint(&self) -> usize;
    /// Warning diagnostics currently recorded for the project, grouped by file
    /// (fresh after [`Self::lint`]).
    async fn warnings(&self) -> WarningsByFile;
    /// A replacement for `file` aimed at clearing `warnings` (None when the model
    /// has nothing usable). Only called for warnings classified as safe.
    async fn propose_warning_fix(
        &self,
        file: &str,
        path: &Path,
        warnings: &[String],
    ) -> Option<(String, LlmUsage)>;

    /// A replacement for the single node at the 1-based `(line, column)` the warning
    /// points at — the AST edit path's ask. `node` is the node's current text and
    /// `warning` the compiler's words, both for the prompt. Only consulted when targeted
    /// edits are enabled; the default declines, so an implementation that predates
    /// targeting keeps whole-file fixing.
    async fn propose_warning_edit(
        &self,
        _file: &str,
        _path: &Path,
        _line: u64,
        _column: u64,
        _node: &str,
        _warning: &str,
    ) -> Option<(String, LlmUsage)> {
        None
    }
}

/// Resolve a diagnostic's file path to something writable.
///
/// Compilers report paths relative to the directory the build ran in (`build/` for an
/// ESP-IDF or CMake run), so each candidate base is tried in turn.
pub fn resolve_source_path(file: &str, bases: &[PathBuf]) -> Option<PathBuf> {
    let direct = Path::new(file);
    if direct.is_file() {
        return Some(direct.to_path_buf());
    }
    for base in bases {
        let candidate = base.join(file);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Whether `path` lies inside `root` — the project a run is allowed to edit.
///
/// A compiler reports files the project does not own: an ESP-IDF component under
/// `~/.espressif/esp-idf`, a managed dependency, a system header. Rewriting one of those is never the
/// fix (the project's own source is), and a round spent on it cannot lower the project's error count,
/// so the loop would spend its whole budget and report failure without ever attempting the thing it
/// exists to fix. The whole-application `protocomm_console.c` error that shadowed a component
/// collision is exactly that case: the SDK file was a *symptom*, and the collision was in a component
/// of the project.
///
/// Both sides are canonicalised because the diagnostic's path and the root may name the same
/// directory through different spellings (a symlink, `.`/`..`, a relative base). A path that cannot
/// be resolved falls back to its own spelling.
fn is_within_project(path: &Path, root: &Path) -> bool {
    let canonical = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    canonical(path).starts_with(canonical(root))
}

/// A fix is rolled back unless the file's error count strictly went down.
fn should_revert(before: usize, after: usize) -> bool {
    after >= before
}

fn has_build_dir(dir: &Path) -> bool {
    std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .any(|e| e.path().is_dir() && e.file_name().to_string_lossy().starts_with("build"))
        })
        .unwrap_or(false)
}

/// Nearest ancestor of `path` that owns the build: it holds a `build*`
/// directory, or a project marker (`.git` / `.spire`). Falls back to `path`.
///
/// The UI hands Build/Lint/Verify (and Fix & Verify) the *selected subproject's*
/// absolute path, while the compile database and build directories live at the
/// project root.
pub fn find_project_root(path: &Path) -> PathBuf {
    let original = path.to_path_buf();
    let mut dir = path.to_path_buf();
    loop {
        if has_build_dir(&dir) || dir.join(".git").exists() || dir.join(".spire").exists() {
            return dir;
        }
        if !dir.pop() {
            return original;
        }
    }
}

/// Directories a relative diagnostic path may be rooted at: the project root
/// plus every `build*` directory beneath it (compilers report paths relative to
/// the directory the build ran in, e.g. `../main/main.cpp` from `build/`).
pub fn diagnostic_bases(project_root: &Path) -> Vec<PathBuf> {
    let mut bases = vec![project_root.to_path_buf()];
    if let Ok(rd) = std::fs::read_dir(project_root) {
        let mut builds: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.is_dir()
                    && p.file_name()
                        .map(|n| n.to_string_lossy().starts_with("build"))
                        .unwrap_or(false)
            })
            .collect();
        builds.sort();
        bases.extend(builds);
    }
    bases
}

fn total(errors: &ErrorsByFile) -> usize {
    errors.values().map(|v| v.len()).sum()
}

/// Platform ids that have a `build-<id>` directory at the project root.
///
/// These are the platforms a run can be *verified against* — `build-a7s`,
/// `build-rpi5`, … (`build`, `builddir` and `build-native` are not platforms, so
/// only names of the form `build-<id>` count).
pub fn platform_build_dirs(project_root: &Path) -> Vec<String> {
    let mut out: Vec<String> = std::fs::read_dir(project_root)
        .map(|rd| {
            rd.flatten()
                .filter(|e| e.path().is_dir())
                .filter_map(|e| {
                    let name = e.file_name().to_string_lossy().to_string();
                    name.strip_prefix("build-")
                        .filter(|id| !id.is_empty())
                        .map(|id| id.to_string())
                })
                .collect()
        })
        .unwrap_or_default();
    out.sort();
    out
}

/// The file a successful build actually wrote, or `None` when there is none to name.
///
/// ESP-IDF writes `<project>.bin` (and `<project>.elf`) into `build/`. The path is **discovered**
/// from the build directory the run used (`build/`, or `build-<platform>` when one was named), never
/// guessed from the target's name — a guessed path is how "built: …" points at a file that does not
/// exist. A `.bin` is preferred because it is what a board is flashed with; `.elf` is the fallback.
/// A host CMake executable has no extension and is deliberately not named here.
pub fn built_artifact(project_root: &Path, platform: &str) -> Option<PathBuf> {
    let mut dirs = vec![project_root.join("build")];
    let trimmed = platform.trim();
    if !trimmed.is_empty() {
        let per_platform = project_root.join(format!("build-{trimmed}"));
        if per_platform != dirs[0] {
            dirs.push(per_platform);
        }
    }

    let mut bins: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    let mut elfs: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase();
            let is_bin = ext == "bin";
            let is_elf = ext == "elf";
            if !is_bin && !is_elf {
                continue;
            }
            let modified = entry
                .metadata()
                .and_then(|m| m.modified())
                .unwrap_or(std::time::UNIX_EPOCH);
            if is_bin {
                bins.push((modified, path));
            } else {
                elfs.push((modified, path));
            }
        }
    }

    // The `.bin` is what a board is flashed with; the `.elf` is the fallback a host or debug
    // workflow reports. Newest wins, because a stale image is worse than no image.
    bins.into_iter()
        .max_by_key(|(modified, _)| *modified)
        .or_else(|| elfs.into_iter().max_by_key(|(modified, _)| *modified))
        .map(|(_, path)| path)
}

/// Best-effort platform for a run that did not name one.
///
/// The action rail has no platform context, so a run can arrive with no platform
/// at all — and `build` then compiles whichever `build*` directory discovery
/// returns first, which may be an entirely different target. Prefer the platform
/// encoded in the build target name (`ai-trap-rpi5` → `rpi5`), then the only
/// build directory, and otherwise admit we cannot tell (None) rather than guess.
pub fn derive_platform(project_root: &Path, target: Option<&str>) -> Option<String> {
    let platforms = platform_build_dirs(project_root);
    if let Some(target) = target {
        if let Some(hit) = platforms.iter().find(|p| target.ends_with(p.as_str())) {
            return Some(hit.clone());
        }
    }
    if platforms.len() == 1 {
        return platforms.into_iter().next();
    }
    None
}

/// Decide which platform this run must verify against, or explain why we cannot.
///
/// An explicit selection always wins. Otherwise we try to derive one (target name,
/// or a single build directory). With several candidate builds and nothing to
/// choose between them we REFUSE rather than guess: `build` would otherwise
/// compile whichever `build*` directory discovery returns first — a different
/// target's sources — and the loop would try to "fix" that target instead.
pub fn resolve_platform(
    project_root: &Path,
    requested: Option<&str>,
    target: Option<&str>,
) -> Result<Option<String>, String> {
    if let Some(platform) = requested.filter(|p| !p.is_empty()) {
        return Ok(Some(platform.to_string()));
    }
    if let Some(platform) = derive_platform(project_root, target) {
        return Ok(Some(platform));
    }
    let platforms = platform_build_dirs(project_root);
    if platforms.len() > 1 {
        return Err(format!(
            "no platform selected — Fix & Verify must compile and verify one target. \
             Select a build target or platform first (available: {}). Nothing was changed.",
            platforms.join(", ")
        ));
    }
    // No configured builds (or exactly one): discovery is unambiguous enough.
    Ok(None)
}

/// Which of autofix's two passes the loop is running. The spine is the same either
/// way; only what counts as a target, what a proposal is written from, and what
/// "the project got worse" means differ.
#[derive(Clone, Copy, PartialEq)]
enum Phase {
    /// Compile errors reported by the build.
    Errors,
    /// Safely-fixable analyzer warnings, after a clean compile.
    Warnings,
}

/// What a verification observed: the errors the project has, plus the warnings the
/// linter reported. `warnings` is only measured during the warning phase; the
/// safely-fixable subset is derived from it with `safe_warnings` where it is read.
#[derive(Clone, Default)]
struct AutofixObs {
    errors: ErrorsByFile,
    warnings: WarningsByFile,
}

impl Observation for AutofixObs {
    fn is_clean(&self) -> bool {
        // "Clean" means the project compiles. Warnings are a separate concern, and
        // `AutofixReport::success` has always meant errors only.
        total(&self.errors) == 0
    }
}

/// Expose autofix's error phase to the general modify spine.
///
/// The spine owns the control flow — rounds, the tried set, rolling back a change
/// that earned nothing, and rejecting a round before any per-file verdict — while
/// everything autofix-specific stays here: the report, the log wording, the byte
/// backups, and the two acceptance rules.
///
/// ## The rebuild cadence is part of the contract
///
/// [`AutofixDriver::errors`] *reads* the diagnostics already recorded, while
/// `rebuild` recompiles. The spine verifies once before a round's writes and once
/// after, so this dispatches on exactly that: read before, rebuild after, and also
/// rebuild whenever a rollback has left the recorded diagnostics describing a file
/// that is no longer on disk. That keeps the number of compiles identical to the
/// hand-written loop this replaced — which is what lets the driver's existing tests
/// stand as the migration's regression net.
struct AutofixAdapter<'a> {
    driver: &'a dyn AutofixDriver,
    bases: &'a [PathBuf],
    /// Which pass this is: compile errors, or safely-fixable warnings.
    phase: Phase,
    /// Whether the warning phase targets single nodes (`targeted_edit`) instead of
    /// rewriting whole files. Opt-in, off by default.
    targeted: bool,
    /// The safely-fixable warning count when the warning phase began. The round gate
    /// compares against this baseline rather than against the round, so a round that
    /// fails to improve on an earlier win is rolled back.
    safe_before: usize,
    /// Built as the loop runs and handed back at the end. The log lines are
    /// autofix's, so the UI and the tests keep reading what they always read.
    report: Mutex<AutofixReport>,
    /// The ORIGINAL bytes of each file, taken once, so a rollback always restores the
    /// state the project had before this run started.
    backups: Mutex<BTreeMap<String, String>>,
    /// What the loop is working from, and where `targets` comes from.
    current: Mutex<AutofixObs>,
    /// The observation at the start of the round, so a rollback can explain itself in
    /// the counts a user can see.
    round_start: Mutex<AutofixObs>,
    /// Writes since the previous verification.
    wrote_since_verify: Mutex<usize>,
    /// Files written during the round that just ended, for the rejection log.
    last_round_writes: Mutex<usize>,
    /// Set by a rollback: the recorded diagnostics no longer describe the disk.
    needs_rebuild: Mutex<bool>,
    /// Rounds that changed something — what `AutofixReport::rounds` means.
    rounds: Mutex<usize>,
}

impl<'a> AutofixAdapter<'a> {
    /// The error phase. The build's recorded errors seed the loop, so it knows what
    /// to work on before its first verification.
    fn errors(
        driver: &'a dyn AutofixDriver,
        bases: &'a [PathBuf],
        errors: ErrorsByFile,
        report: AutofixReport,
        targeted: bool,
    ) -> Self {
        let obs = AutofixObs {
            errors,
            warnings: WarningsByFile::new(),
        };
        Self::build(
            driver,
            bases,
            Phase::Errors,
            0,
            obs,
            report,
            BTreeMap::new(),
            targeted,
        )
    }

    /// The warning phase. The first lint seeds the loop, and its safely-fixable count
    /// becomes the baseline the round gate is measured against. `backups` are carried
    /// over from the error phase, so a warning fix still rolls back to the bytes the
    /// project had before the run started.
    fn warnings(
        driver: &'a dyn AutofixDriver,
        bases: &'a [PathBuf],
        warnings: WarningsByFile,
        report: AutofixReport,
        backups: BTreeMap<String, String>,
        targeted: bool,
    ) -> Self {
        let safe_before = total(&safe_warnings(&warnings));
        let obs = AutofixObs {
            errors: ErrorsByFile::new(),
            warnings,
        };
        Self::build(
            driver,
            bases,
            Phase::Warnings,
            safe_before,
            obs,
            report,
            backups,
            targeted,
        )
    }

    // One argument over the lint's limit, and each is a distinct piece of the adapter's
    // config — bundling them would hide what the two phase constructors actually choose.
    #[allow(clippy::too_many_arguments)]
    fn build(
        driver: &'a dyn AutofixDriver,
        bases: &'a [PathBuf],
        phase: Phase,
        safe_before: usize,
        obs: AutofixObs,
        report: AutofixReport,
        backups: BTreeMap<String, String>,
        targeted: bool,
    ) -> Self {
        Self {
            driver,
            bases,
            phase,
            targeted,
            safe_before,
            report: Mutex::new(report),
            backups: Mutex::new(backups),
            current: Mutex::new(obs.clone()),
            round_start: Mutex::new(obs),
            wrote_since_verify: Mutex::new(0),
            last_round_writes: Mutex::new(0),
            needs_rebuild: Mutex::new(false),
            rounds: Mutex::new(0),
        }
    }

    fn log(&self, line: String) {
        self.report.lock().unwrap().log.push(line);
    }

    /// Record that a file could not be attempted, with autofix's wording.
    fn skip(&self, file: &str, why: String) {
        self.log(format!("skip {file}: {why}"));
        let mut report = self.report.lock().unwrap();
        if !report.files_skipped.iter().any(|f| f == file) {
            report.files_skipped.push(file.to_string());
        }
    }

    /// The node's current text at the 1-based `(line, column)`, for the prompt. Read from
    /// the backup when present (so a later round sees the original, not a prior edit),
    /// else from disk.
    fn node_text(&self, file: &str, path: &Path, line: u64, column: u64) -> String {
        let source = self
            .backups
            .lock()
            .unwrap()
            .get(file)
            .cloned()
            .or_else(|| std::fs::read_to_string(path).ok())
            .unwrap_or_default();
        if line == 0 || column == 0 {
            return String::new();
        }
        crate::build::targeted_edit::locate_node(
            &source,
            (line - 1) as usize,
            (column - 1) as usize,
        )
        .map(|span| source[span.start_byte..span.end_byte].to_string())
        .unwrap_or_default()
    }

    /// What `run_autofix` continues with: the report, the backups (the warning phase
    /// reuses them so a warning fix can still be rolled back), and the final
    /// observation.
    fn into_parts(self) -> (AutofixReport, BTreeMap<String, String>, AutofixObs) {
        let mut report = self.report.into_inner().unwrap();
        report.rounds = self.rounds.into_inner().unwrap();
        let backups = self.backups.into_inner().unwrap();
        let obs = self.current.into_inner().unwrap();
        (report, backups, obs)
    }
}

impl ModifyDriver for AutofixAdapter<'_> {
    type Obs = AutofixObs;

    fn targets(&self) -> Vec<ChangeTarget> {
        let current = self.current.lock().unwrap();
        let mut out = Vec::new();
        match self.phase {
            Phase::Errors => {
                let project_root = self.bases.first();
                for file in current.errors.keys() {
                    let Some(path) = resolve_source_path(file, self.bases) else {
                        // Keep the existing "not found on disk" verdict in `propose`.
                        out.push(ChangeTarget::new(file.clone(), PathBuf::from(file)));
                        continue;
                    };
                    // A diagnostic outside the project is not ours to rewrite; attempting it could
                    // only spend a round that leaves the error count where it was.
                    if let Some(root) = project_root {
                        if !is_within_project(&path, root) {
                            self.skip(file, "not auto-fixable — outside the project".to_string());
                            continue;
                        }
                    }
                    out.push(ChangeTarget::new(file.clone(), path));
                }
            }
            Phase::Warnings => {
                for (file, diags) in safe_warnings(&current.warnings) {
                    let path = resolve_source_path(&file, self.bases)
                        .unwrap_or_else(|| PathBuf::from(&file));
                    let messages: Vec<String> = diags.iter().map(|d| d.message.clone()).collect();
                    let mut target = ChangeTarget::new(file, path).with_context(messages);
                    // Targeted mode anchors the edit at the first warning that named a
                    // position, so the AST edit splices exactly there. The loop re-derives
                    // targets each round, so the next warning is picked up after this one
                    // is cleared. No position → whole-file, as before.
                    if self.targeted {
                        let positioned = diags.iter().find_map(|d| {
                            d.position()
                                .filter(|&(l, c)| l > 0 && c > 0)
                                .map(|pos| (d, pos))
                        });
                        if let Some((diag, (line, column))) = positioned {
                            target = target
                                .with_context(vec![diag.message.clone()])
                                .with_span(line, column);
                        }
                    }
                    out.push(target);
                }
            }
        }
        out
    }

    async fn propose(&self, target: &ChangeTarget) -> Option<String> {
        let file = &target.id;
        let Some(path) = resolve_source_path(file, self.bases) else {
            self.skip(file, "not found on disk".to_string());
            return None;
        };
        // Back up the ORIGINAL bytes once, before the model can touch them.
        {
            let mut backups = self.backups.lock().unwrap();
            if !backups.contains_key(file) {
                match std::fs::read_to_string(&path) {
                    Ok(orig) => {
                        backups.insert(file.clone(), orig);
                    }
                    Err(e) => {
                        drop(backups);
                        self.skip(file, format!("cannot read ({e})"));
                        return None;
                    }
                }
            }
        }
        match self.phase {
            // Error-phase proposals are whole-file rewrites; usage is not yet carried on
            // that path, so the report falls back to the chars/4 estimate.
            Phase::Errors => {
                let proposal = self.driver.propose(file, &path).await;
                match proposal {
                    None => {
                        self.skip(file, "no fix proposed".to_string());
                        None
                    }
                    Some(content) if content.trim().is_empty() => {
                        self.skip(file, "empty proposal".to_string());
                        None
                    }
                    Some(content) => {
                        let completion = crate::build::generic_helpers::estimate_tokens(&content);
                        let mut report = self.report.lock().unwrap();
                        report.completion_tokens_estimate += completion;
                        Some(content)
                    }
                }
            }
            Phase::Warnings => {
                // The prompt is rebuilt here (with the same `generic_helpers` builders the
                // coordinator calls) so the report has a prompt number even before usage is
                // plumbed; completion prefers the server's real `usage` when the driver
                // captured it, else the estimate.
                let prompt_tokens: usize;
                let proposal: Option<(String, LlmUsage)> = match target.span {
                    Some((line, column)) => {
                        let node = self.node_text(file, &path, line, column);
                        let warning = target.context.first().map(String::as_str).unwrap_or("");
                        let prompt = crate::build::generic_helpers::warning_edit_prompt(
                            &path.to_string_lossy(),
                            line,
                            column,
                            &node,
                            warning,
                        );
                        prompt_tokens = crate::build::generic_helpers::estimate_tokens(&prompt);
                        self.driver
                            .propose_warning_edit(file, &path, line, column, &node, warning)
                            .await
                    }
                    None => {
                        let content = std::fs::read_to_string(&path).unwrap_or_default();
                        let prompt = crate::build::generic_helpers::warning_fix_prompt(
                            &path.to_string_lossy(),
                            &content,
                            &target.context,
                        );
                        prompt_tokens = crate::build::generic_helpers::estimate_tokens(&prompt);
                        self.driver
                            .propose_warning_fix(file, &path, &target.context)
                            .await
                    }
                };
                match proposal {
                    None => {
                        self.skip(file, "no warning fix proposed".to_string());
                        None
                    }
                    // Only the whole-file path treats an empty answer as a failure — an empty
                    // *file* is never a fix. For a span target an empty replacement is the
                    // deletion the edit prompt asks for ("return an empty block"), and a
                    // comment-only answer is normalised to it by `is_code_free`; `apply`
                    // splices it as a node removal. `propose` is only reached with a real
                    // reply, so there is no failure mode left for it to mean here.
                    Some((content, _)) if content.trim().is_empty() && target.span.is_none() => {
                        self.skip(file, "empty proposal".to_string());
                        None
                    }
                    Some((content, usage)) => {
                        let completion = if usage.completion_tokens > 0 {
                            usage.completion_tokens as usize
                        } else {
                            crate::build::generic_helpers::estimate_tokens(&content)
                        };
                        let prompt = if usage.prompt_tokens > 0 {
                            usage.prompt_tokens as usize
                        } else {
                            prompt_tokens
                        };
                        let mut report = self.report.lock().unwrap();
                        report.prompt_tokens_estimate += prompt;
                        report.completion_tokens_estimate += completion;
                        Some(content)
                    }
                }
            }
        }
    }

    async fn verify(&self) -> AutofixObs {
        let wrote = {
            let mut w = self.wrote_since_verify.lock().unwrap();
            let n = *w;
            *w = 0;
            n
        };
        let stale = {
            let mut s = self.needs_rebuild.lock().unwrap();
            let v = *s;
            *s = false;
            v
        };
        if wrote > 0 {
            *self.rounds.lock().unwrap() += 1;
            *self.last_round_writes.lock().unwrap() = wrote;
        }
        if wrote > 0 || stale {
            // Just wrote, or a rollback invalidated the record: re-measure.
            let fresh = match self.phase {
                Phase::Errors => AutofixObs {
                    errors: self.driver.rebuild().await,
                    warnings: WarningsByFile::new(),
                },
                // The warning phase's re-measure is what the round gate reads: rebuild
                // (errors must stay at zero), re-lint, re-read.
                Phase::Warnings => {
                    let errors = self.driver.rebuild().await;
                    let _ = self.driver.lint().await;
                    AutofixObs {
                        errors,
                        warnings: self.driver.warnings().await,
                    }
                }
            };
            *self.current.lock().unwrap() = fresh.clone();
            if wrote == 0 {
                *self.round_start.lock().unwrap() = fresh.clone();
            }
            return fresh;
        }
        // A read of what is already recorded — nothing was written since, so the
        // diagnostics still describe the disk.
        let current = self.current.lock().unwrap().clone();
        if wrote == 0 {
            *self.round_start.lock().unwrap() = current.clone();
        }
        current
    }

    fn accept(&self, target: &ChangeTarget, before: &AutofixObs, after: &AutofixObs) -> bool {
        match self.phase {
            Phase::Errors => {
                let b = before.errors.get(&target.id).map(|v| v.len()).unwrap_or(0);
                let a = after.errors.get(&target.id).map(|v| v.len()).unwrap_or(0);
                if should_revert(b, a) {
                    return false;
                }
                let mut report = self.report.lock().unwrap();
                if !report.files_fixed.iter().any(|f| f == &target.id) {
                    report.files_fixed.push(target.id.clone());
                }
                true
            }
            Phase::Warnings => {
                // The warning gate is per ROUND, not per file (see `reject_round`), so
                // once the round survives, every file it wrote is kept.
                let mut report = self.report.lock().unwrap();
                if !report.warnings_fixed.iter().any(|f| f == &target.id) {
                    report.warnings_fixed.push(target.id.clone());
                }
                true
            }
        }
    }

    fn reject_round(&self, before: &AutofixObs, after: &AutofixObs) -> bool {
        let writes = *self.last_round_writes.lock().unwrap();
        let round = *self.rounds.lock().unwrap();
        match self.phase {
            Phase::Errors => {
                let (before_total, after_total) = (total(&before.errors), total(&after.errors));
                if after_total <= before_total {
                    return false;
                }
                // A rewrite can reduce its own file's errors while breaking something
                // else (a shared header, say), so the project is judged as a whole
                // before any per-file verdict is trusted.
                self.log(format!(
                    "round {round} made the project worse ({before_total} → {after_total} errors); rolled back {writes} file(s)"
                ));
                true
            }
            Phase::Warnings => {
                let errors_after = total(&after.errors);
                let safe_after = total(&safe_warnings(&after.warnings));
                // Mirrors the error gate: no error may appear AND the safely-fixable
                // count must actually fall below the level the phase started at.
                if errors_after > 0 || safe_after >= self.safe_before {
                    self.log(format!(
                        "warning round {round} rolled back ({} → {} safe warning(s), {} error(s))",
                        self.safe_before, safe_after, errors_after
                    ));
                    return true;
                }
                // Emitted here, not in `accept`: this is the one line per round, and
                // `accept` runs once per file.
                self.log(format!(
                    "warning round {round} kept: {} → {} safe warning(s)",
                    self.safe_before, safe_after
                ));
                false
            }
        }
    }

    async fn apply(&self, target: &ChangeTarget, content: &str) -> Result<(), String> {
        let Some(path) = resolve_source_path(&target.id, self.bases) else {
            self.skip(&target.id, "not found on disk".to_string());
            return Err("not found on disk".to_string());
        };
        // A targeted edit splices `content` (the node replacement) into the original and
        // re-renders; the printer refuses a replacement that does not parse, which keeps a
        // broken model answer off the disk instead of committing it.
        let bytes_to_write = match target.span {
            Some((line, column)) => {
                let source = self
                    .backups
                    .lock()
                    .unwrap()
                    .get(&target.id)
                    .cloned()
                    .or_else(|| std::fs::read_to_string(&path).ok())
                    .unwrap_or_default();
                match crate::build::targeted_edit::edit_and_render(
                    &source,
                    (line - 1) as usize,
                    (column - 1) as usize,
                    content,
                ) {
                    Some(rendered) => rendered,
                    None => {
                        self.skip(&target.id, "replacement does not parse".to_string());
                        return Err("replacement does not parse".to_string());
                    }
                }
            }
            None => content.to_string(),
        };
        if let Err(e) = std::fs::write(&path, bytes_to_write) {
            self.skip(&target.id, format!("write failed ({e})"));
            return Err(format!("write failed ({e})"));
        }
        match self.phase {
            Phase::Errors => {
                let before = self
                    .round_start
                    .lock()
                    .unwrap()
                    .errors
                    .get(&target.id)
                    .map(|v| v.len())
                    .unwrap_or(0);
                self.log(format!(
                    "applied fix to {} ({before} error(s) before)",
                    target.id
                ));
            }
            Phase::Warnings => {
                // The number of warnings the fix was asked to clear, carried on the
                // target because that is what the model was given.
                self.log(format!(
                    "applied warning fix to {} ({} warning(s) reported)",
                    target.id,
                    target.context.len()
                ));
            }
        }
        *self.wrote_since_verify.lock().unwrap() += 1;
        Ok(())
    }

    async fn revert(&self, target: &ChangeTarget) -> Result<(), String> {
        if let (Some(orig), Some(path)) = (
            self.backups.lock().unwrap().get(&target.id).cloned(),
            resolve_source_path(&target.id, self.bases),
        ) {
            let _ = std::fs::write(&path, orig);
        }
        match self.phase {
            Phase::Errors => {
                let (before, now) = {
                    let start = self.round_start.lock().unwrap();
                    let current = self.current.lock().unwrap();
                    (
                        start.errors.get(&target.id).map(|v| v.len()).unwrap_or(0),
                        current.errors.get(&target.id).map(|v| v.len()).unwrap_or(0),
                    )
                };
                self.log(format!("reverted {}: errors {before} → {now}", target.id));
                let mut report = self.report.lock().unwrap();
                if !report.files_reverted.iter().any(|f| f == &target.id) {
                    report.files_reverted.push(target.id.clone());
                }
            }
            Phase::Warnings => {
                // No per-file line here: the round-level message explains the rollback.
                let mut report = self.report.lock().unwrap();
                if !report.warnings_reverted.iter().any(|f| f == &target.id) {
                    report.warnings_reverted.push(target.id.clone());
                }
            }
        }
        // The file is back to its original bytes, so the recorded diagnostics no longer
        // describe it: the next verification must re-measure.
        *self.needs_rebuild.lock().unwrap() = true;
        Ok(())
    }
}

/// Run the autonomous loop: apply a fix per error file, rebuild, keep what
/// helped and roll back what did not.
///
/// `bases` are the directories a relative diagnostic path may be rooted at
/// (project root plus its `build*` directories). `max_rounds` bounds the work;
/// each file is attempted at most once, so a bad fix can never oscillate.
pub async fn run_autofix(
    driver: &dyn AutofixDriver,
    bases: &[PathBuf],
    max_rounds: usize,
) -> AutofixReport {
    // Targeted edits are opt-in until measured: the flag flips the warning phase from
    // whole-file rewriting to single-node edits through `targeted_edit`.
    let targeted = std::env::var("SPIRE_TARGETED_EDITS").is_ok_and(|v| !v.is_empty() && v != "0");
    run_autofix_inner(driver, bases, max_rounds, targeted).await
}

/// `run_autofix`, with the targeted flag explicit — the seam the tests use, so the flag
/// never races a process-global environment variable.
///
/// Public for the live measurement harness (`tests/targeted_edit_live_measurement.rs`),
/// which drives this loop against the real endpoint: it is the only way to exercise the
/// warning phase's round gate and the report it produces with a model that actually bills
/// tokens. `run_autofix` remains the entry point the app calls.
pub async fn run_autofix_inner(
    driver: &dyn AutofixDriver,
    bases: &[PathBuf],
    max_rounds: usize,
    targeted: bool,
) -> AutofixReport {
    let mut report = AutofixReport::default();

    // Phase 1 runs on the general modify spine: it owns the rounds, the tried set, the
    // rollback rules, and the order of the verdicts — reject the round before any
    // per-file verdict is trusted. Everything autofix-specific lives in the adapter
    // above: the report, the log wording, the byte backups, and the two rules.
    // A clean build has no compile errors — by definition. If the graph still holds an older run's
    // error nodes (a supersede step that missed them), they are stale, and trusting them claims
    // errors on a tree that just compiled. The exit is the authority, and it cannot be stale.
    let recorded = driver.errors().await;
    let stale = total(&recorded);
    let errors = errors_matching_build(driver.build_ok(), recorded);
    report.errors_before = total(&errors);
    if stale > 0 && report.errors_before == 0 {
        report.log.push(format!(
            "the build exited clean, so {stale} recorded error(s) from an earlier run are ignored"
        ));
    }
    if report.errors_before == 0 {
        report
            .log
            .push("no compile errors reported — skipping the error phase".to_string());
    }
    let adapter = AutofixAdapter::errors(driver, bases, errors, report, targeted);
    let _ = run_modify_loop(&adapter, max_rounds).await;
    let (mut report, backups, obs) = adapter.into_parts();
    report.errors_after = total(&obs.errors);
    // `report.rounds` is the adapter's count for the phase that just ran. Phase 2
    // reuses the field for its own count, so this one is kept aside first.
    let error_rounds = report.rounds;

    // ── Phase 2: safely-fixable warnings ─────────────────────────────────────
    // Runs only on a clean compile (fixing warnings on a broken build proves
    // nothing) and only for warnings classified as behaviour-preserving. The same
    // spine drives it; what differs is the gate, which here is per ROUND rather
    // than per file — keep the round only if no error appeared AND the
    // safely-fixable count fell below where the phase began.
    let mut measured: Option<WarningsByFile> = None;
    if report.errors_after == 0 {
        let _ = driver.lint().await;
        let warnings = driver.warnings().await;
        report.safe_warnings_before = total(&safe_warnings(&warnings));
        let adapter = AutofixAdapter::warnings(driver, bases, warnings, report, backups, targeted);
        let _ = run_modify_loop(&adapter, max_rounds).await;
        let (mut warnings_report, _backups, obs) = adapter.into_parts();
        // The adapter counts the rounds IT ran, which is what the warning phase's own
        // number means; the error phase's count is put back alongside it.
        warnings_report.warning_rounds = warnings_report.rounds;
        warnings_report.rounds = error_rounds;
        report = warnings_report;
        measured = Some(obs.warnings);
    }

    // Final measurement — a lint already ran whenever phase 2 did.
    let warnings_final = match measured {
        Some(warnings) => warnings,
        None => {
            let _ = driver.lint().await;
            driver.warnings().await
        }
    };
    report.warnings_after = total(&warnings_final);
    report.safe_warnings_after = total(&safe_warnings(&warnings_final));
    report.warnings_held = flatten(&held_warnings(&warnings_final));
    report.success = report.errors_after == 0;
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    fn diag(build_type: &str, severity: &str, file: &str, message: &str) -> RawDiagnostic {
        RawDiagnostic {
            build_type: build_type.to_string(),
            severity: severity.to_string(),
            file: file.to_string(),
            message: message.to_string(),
            line: None,
            column: None,
        }
    }

    /// Warnings are split into "safe to fix automatically" vs "leave for review".
    #[test]
    fn warning_classification_separates_safe_from_judgement() {
        // Safe: removing these cannot change behaviour.
        assert!(warning_is_safe(
            "Value stored to 'dst_uv_h' is never read [deadcode.DeadStores]"
        ));
        assert!(warning_is_safe("unused variable 'x' [-Wunused-variable]"));
        assert!(warning_is_safe("unused parameter 'n' [-Wunused-parameter]"));
        assert!(warning_is_safe(
            "explicitly assigning value of variable to itself [-Wself-assign]"
        ));
        // Judgement calls: reported, never rewritten automatically.
        assert!(!warning_is_safe(
            "Dereference of null pointer [core.NullDereference]"
        ));
        assert!(!warning_is_safe(
            "comparison of integers of different signs [-Wsign-compare]"
        ));
        assert!(!warning_is_safe(
            "format specifies type 'int' but the argument has type 'long' [-Wformat]"
        ));
        assert!(!warning_is_safe(""));
    }

    #[test]
    fn warnings_are_grouped_and_split_by_safety() {
        let diags = [
            diag("build", "error", "a.cpp", "boom"),
            diag(
                "lint",
                "warning",
                "a.cpp",
                "dead store [deadcode.DeadStores]",
            ),
            diag(
                "lint",
                "warning",
                "a.cpp",
                "null deref [core.NullDereference]",
            ),
            diag(
                "lint",
                "warning",
                "b.cpp",
                "unused variable [-Wunused-variable]",
            ),
            diag("lint", "warning", "", "no file"),
        ];

        let warnings = warnings_from(&diags);
        assert_eq!(warnings.len(), 2, "errors are not warnings: {warnings:?}");
        assert_eq!(warnings["a.cpp"].len(), 2);

        let safe = safe_warnings(&warnings);
        assert_eq!(total(&safe), 2, "{safe:?}");
        assert!(safe.contains_key("a.cpp") && safe.contains_key("b.cpp"));

        let held = held_warnings(&warnings);
        assert_eq!(total(&held), 1, "{held:?}");
        assert!(held.contains_key("a.cpp") && !held.contains_key("b.cpp"));
        assert!(
            flatten(&held).iter().any(|l| l.contains("NullDereference")),
            "the held list names the finding: {held:?}"
        );
    }

    /// Canned driver: `errors()` reports the current state and `rebuild()`
    /// advances to the next scripted state, so convergence and regressions are
    /// exact.
    struct FakeDriver {
        states: Mutex<std::collections::VecDeque<ErrorsByFile>>,
        /// file -> replacement the model would return (absent = nothing to offer).
        proposals: Mutex<BTreeMap<String, Option<String>>>,
        rebuilds: Mutex<usize>,
        /// Scripted warning state: `warnings()` reports the front and a `rebuild()`
        /// (the build+lint re-measure) advances it, so a fix that clears a warning
        /// becomes visible exactly as it would in a real run.
        warning_states: Mutex<std::collections::VecDeque<WarningsByFile>>,
        warning_proposals: Mutex<BTreeMap<String, Option<String>>>,
        warning_edits: Mutex<BTreeMap<String, Option<String>>>,
        usage: LlmUsage,
        lints: Mutex<usize>,
        /// The exit the build that ran before the loop reported; `None` (the default) means the
        /// graph is the only evidence, as an implementation that predates `build_ok` provides.
        build_ok: Option<bool>,
    }

    impl FakeDriver {
        fn new(states: Vec<ErrorsByFile>) -> Self {
            Self {
                states: Mutex::new(states.into()),
                proposals: Mutex::new(BTreeMap::new()),
                rebuilds: Mutex::new(0),
                warning_states: Mutex::new(std::collections::VecDeque::new()),
                warning_proposals: Mutex::new(BTreeMap::new()),
                warning_edits: Mutex::new(BTreeMap::new()),
                usage: LlmUsage::default(),
                lints: Mutex::new(0),
                build_ok: None,
            }
        }

        /// Script the exit of the build that ran before the loop, so a test can prove a clean exit
        /// overrides stale recorded errors.
        fn with_build_ok(mut self, ok: bool) -> Self {
            self.build_ok = Some(ok);
            self
        }

        fn proposing(self, file: &str, content: &str) -> Self {
            self.proposals
                .lock()
                .unwrap()
                .insert(file.to_string(), Some(content.to_string()));
            self
        }

        /// Script the warnings the tools report, in order.
        fn with_warnings(self, states: Vec<WarningsByFile>) -> Self {
            *self.warning_states.lock().unwrap() = states.into();
            self
        }

        fn proposing_warning_fix(self, file: &str, content: &str) -> Self {
            self.warning_proposals
                .lock()
                .unwrap()
                .insert(file.to_string(), Some(content.to_string()));
            self
        }

        fn proposing_warning_edit(self, file: &str, content: &str) -> Self {
            self.warning_edits
                .lock()
                .unwrap()
                .insert(file.to_string(), Some(content.to_string()));
            self
        }

        fn with_usage(mut self, usage: LlmUsage) -> Self {
            self.usage = usage;
            self
        }
    }

    #[async_trait::async_trait]
    impl AutofixDriver for FakeDriver {
        async fn errors(&self) -> ErrorsByFile {
            self.states
                .lock()
                .unwrap()
                .front()
                .cloned()
                .unwrap_or_default()
        }
        fn build_ok(&self) -> Option<bool> {
            self.build_ok
        }
        async fn propose(&self, file: &str, _path: &Path) -> Option<String> {
            self.proposals.lock().unwrap().get(file).cloned().flatten()
        }
        async fn rebuild(&self) -> ErrorsByFile {
            *self.rebuilds.lock().unwrap() += 1;
            // A rebuild IS the build+lint re-measure, so scripted warnings advance
            // together with the scripted errors.
            {
                let mut warnings = self.warning_states.lock().unwrap();
                if warnings.len() > 1 {
                    warnings.pop_front();
                }
            }
            let mut states = self.states.lock().unwrap();
            if states.len() > 1 {
                states.pop_front();
            }
            states.front().cloned().unwrap_or_default()
        }
        async fn lint(&self) -> usize {
            *self.lints.lock().unwrap() += 1;
            total(&self.warnings().await)
        }
        async fn warnings(&self) -> WarningsByFile {
            self.warning_states
                .lock()
                .unwrap()
                .front()
                .cloned()
                .unwrap_or_default()
        }
        async fn propose_warning_fix(
            &self,
            file: &str,
            _path: &Path,
            _warnings: &[String],
        ) -> Option<(String, LlmUsage)> {
            self.warning_proposals
                .lock()
                .unwrap()
                .get(file)
                .cloned()
                .flatten()
                .map(|content| (content, self.usage))
        }

        async fn propose_warning_edit(
            &self,
            file: &str,
            _path: &Path,
            _line: u64,
            _column: u64,
            _node: &str,
            _warning: &str,
        ) -> Option<(String, LlmUsage)> {
            self.warning_edits
                .lock()
                .unwrap()
                .get(file)
                .cloned()
                .flatten()
                .map(|content| (content, self.usage))
        }
    }

    fn errs(entries: &[(&str, usize)]) -> ErrorsByFile {
        entries
            .iter()
            .map(|(f, n)| {
                (
                    f.to_string(),
                    (0..*n)
                        .map(|i| Diagnostic {
                            message: format!("{f}:{i}:1: error: boom"),
                            line: None,
                            column: None,
                        })
                        .collect(),
                )
            })
            .collect()
    }

    /// Warnings map with one warning per `(file, tag)` pair.
    fn warns(entries: &[(&str, &str)]) -> WarningsByFile {
        let mut out = WarningsByFile::new();
        for (file, tag) in entries {
            out.entry(file.to_string()).or_default().push(Diagnostic {
                message: format!("{file}:1:1: warning: something [{tag}]"),
                line: None,
                column: None,
            });
        }
        out
    }

    /// A fix that clears the file's errors is kept, and the loop stops as soon as
    /// nothing is left to fix.
    #[tokio::test]
    async fn converges_and_keeps_the_fix() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("a.cpp");
        std::fs::write(&file, "int broken( ;\n").unwrap();

        let driver = FakeDriver::new(vec![errs(&[("a.cpp", 1)]), errs(&[])])
            .proposing("a.cpp", "int fixed() { return 0; }\n");
        let report = run_autofix(&driver, &[tmp.path().to_path_buf()], 5).await;

        assert!(report.success, "{report:?}");
        assert_eq!(report.rounds, 1);
        assert_eq!(report.errors_before, 1);
        assert_eq!(report.errors_after, 0);
        assert_eq!(report.files_fixed, vec!["a.cpp"]);
        assert!(report.files_reverted.is_empty());
        // The verified fix is what stayed on disk.
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "int fixed() { return 0; }\n"
        );
    }

    /// A fix that improves but does not finish the file is kept and retried in
    /// the next round, so a partially-fixed file still converges to zero.
    #[tokio::test]
    async fn keeps_a_partial_improvement_and_retries_the_file() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("a.cpp"), "int broken( ;\n").unwrap();

        let driver = FakeDriver::new(vec![
            errs(&[("a.cpp", 3)]),
            errs(&[("a.cpp", 1)]),
            errs(&[]),
        ])
        .proposing("a.cpp", "int a() { return 0; }\n");
        let report = run_autofix(&driver, &[tmp.path().to_path_buf()], 5).await;

        assert!(report.success, "{report:?}");
        assert_eq!(report.rounds, 2, "3 → 1 → 0: {report:?}");
        assert_eq!(report.errors_after, 0);
        assert_eq!(report.files_fixed, vec!["a.cpp"], "listed once, not twice");
        assert!(report.files_reverted.is_empty());
    }

    /// A fix that does NOT reduce the errors is rolled back byte-for-byte, is not
    /// retried, and the run reports the failure honestly.
    #[tokio::test]
    async fn rolls_back_a_fix_that_does_not_help() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("a.cpp");
        let original = "int still_broken( ;\n";
        std::fs::write(&file, original).unwrap();

        // The rebuild reports the same error count → the fix achieved nothing.
        let driver = FakeDriver::new(vec![errs(&[("a.cpp", 1)]), errs(&[("a.cpp", 1)])])
            .proposing("a.cpp", "int nonsense(\n");
        let report = run_autofix(&driver, &[tmp.path().to_path_buf()], 5).await;

        assert!(!report.success);
        assert_eq!(report.files_reverted, vec!["a.cpp"]);
        assert!(report.files_fixed.is_empty());
        // Reverted exactly: the pre-run bytes are back.
        assert_eq!(std::fs::read_to_string(&file).unwrap(), original);
        assert_eq!(report.rounds, 1, "must not retry a failed fix: {report:?}");
    }

    /// A regression (the fix added errors) is rolled back too.
    #[tokio::test]
    async fn rolls_back_a_fix_that_regresses() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("a.cpp");
        let original = "int one_error( ;\n";
        std::fs::write(&file, original).unwrap();

        let driver = FakeDriver::new(vec![errs(&[("a.cpp", 1)]), errs(&[("a.cpp", 3)])])
            .proposing("a.cpp", "int worse(\n");
        let report = run_autofix(&driver, &[tmp.path().to_path_buf()], 5).await;

        assert_eq!(report.files_reverted, vec!["a.cpp"]);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), original);
        assert!(!report.success);
    }

    /// No proposal → the file is skipped and the loop terminates without a build.
    #[tokio::test]
    async fn skips_files_the_model_cannot_fix() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("a.cpp"), "int broken( ;\n").unwrap();

        let driver = FakeDriver::new(vec![errs(&[("a.cpp", 1)])]);
        let report = run_autofix(&driver, &[tmp.path().to_path_buf()], 5).await;

        assert!(!report.success);
        assert_eq!(report.rounds, 0, "nothing was written: {report:?}");
        assert_eq!(report.files_skipped, vec!["a.cpp"]);
        assert_eq!(
            *driver.rebuilds.lock().unwrap(),
            0,
            "no rebuild without a write"
        );
    }

    /// A diagnostic outside the project — an ESP-IDF component under `~/.espressif`, a managed
    /// dependency, a system header — is not the project's file to rewrite. The whole-application
    /// `protocomm_console.c` failure was exactly this: the SDK file's "no such header" was a symptom
    /// of a component of the project shadowing `console`, and a run that spent its rounds on the SDK
    /// file could never clear a count it did not own. The file is skipped by name, left untouched,
    /// and the loop spends no round on it.
    #[tokio::test]
    async fn skips_a_diagnostic_that_lives_outside_the_project() {
        let project = tempfile::tempdir().unwrap();
        let sdk = tempfile::tempdir().unwrap();
        let sdk_file = sdk.path().join("protocomm_console.c");
        std::fs::write(&sdk_file, "void not_ours(void) {}\n").unwrap();
        let outside = sdk_file.to_string_lossy().to_string();

        let driver = FakeDriver::new(vec![errs(&[(outside.as_str(), 1)])])
            .proposing(&outside, "void rewritten(void) {}\n");
        let report = run_autofix(&driver, &[project.path().to_path_buf()], 5).await;

        assert!(
            !report.success,
            "the SDK file's error is not the project's to clear: {report:?}"
        );
        assert_eq!(report.files_skipped, vec![outside.clone()]);
        assert!(
            report
                .log
                .iter()
                .any(|line| line.contains("outside the project")),
            "the skip names the reason: {:?}",
            report.log
        );
        assert_eq!(
            std::fs::read_to_string(&sdk_file).unwrap(),
            "void not_ours(void) {}\n",
            "a file outside the project was rewritten"
        );
        assert_eq!(
            *driver.rebuilds.lock().unwrap(),
            0,
            "no write means no rebuild"
        );
    }

    /// A project that already compiles is left completely alone.
    #[tokio::test]
    async fn does_nothing_when_there_are_no_errors() {
        let tmp = tempfile::tempdir().unwrap();
        let driver = FakeDriver::new(vec![errs(&[])]);
        let report = run_autofix(&driver, &[tmp.path().to_path_buf()], 5).await;

        assert!(report.success);
        assert_eq!(report.rounds, 0);
        assert_eq!(*driver.rebuilds.lock().unwrap(), 0);
        assert!(report.files_fixed.is_empty());
    }

    /// **A clean build overrides stale recorded errors.** The graph supersedes an old run's
    /// diagnostics on the next one, but a supersede step can miss a node — the env-sensor
    /// `ble_link.cpp` case, where two pre-fix compile errors outlived the fix and a clean `ninja all`
    /// and made "Fix & Verify" report "2 error(s) remain" on a tree that had just built. The build's
    /// exit is the authority: it cannot be stale, so a clean exit means there is nothing to fix.
    #[tokio::test]
    async fn a_clean_build_overrides_stale_recorded_errors() {
        let tmp = tempfile::tempdir().unwrap();
        // The graph still reports two errors from an older run…
        let driver = FakeDriver::new(vec![errs(&[("components/ble_link/src/ble_link.cpp", 2)])])
            .with_build_ok(true);

        // …but the build that ran before the loop exited clean.
        let report = run_autofix(&driver, &[tmp.path().to_path_buf()], 5).await;

        assert_eq!(
            report.errors_before, 0,
            "a clean exit means no compile errors: {report:?}"
        );
        assert_eq!(report.errors_after, 0);
        assert!(report.success, "{report:?}");
        assert_eq!(report.rounds, 0);
        assert!(
            report.files_fixed.is_empty(),
            "nothing is rewritten for a tree that compiles"
        );
        assert_eq!(
            *driver.rebuilds.lock().unwrap(),
            0,
            "there is nothing to fix, so nothing is rebuilt"
        );
        assert!(
            report
                .log
                .iter()
                .any(|line| line.contains("exited clean") && line.contains("ignored")),
            "the trace names why the stale errors were dropped: {:?}",
            report.log
        );
    }

    /// A safe warning is fixed automatically, verified by a re-measure, and kept.
    #[tokio::test]
    async fn fixes_a_safe_warning_and_keeps_it() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("a.cpp");
        std::fs::write(&file, "void f() { int x = 1; }\n").unwrap();

        let driver = FakeDriver::new(vec![errs(&[])])
            .with_warnings(vec![warns(&[("a.cpp", "deadcode.DeadStores")]), warns(&[])])
            .proposing_warning_fix("a.cpp", "void f() {}\n");

        let report = run_autofix(&driver, &[tmp.path().to_path_buf()], 5).await;

        assert!(report.success, "{report:?}");
        assert_eq!(report.safe_warnings_before, 1);
        assert_eq!(report.safe_warnings_after, 0);
        assert_eq!(report.warning_rounds, 1);
        assert_eq!(report.warnings_fixed, vec!["a.cpp"]);
        assert!(report.warnings_reverted.is_empty());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "void f() {}\n");
    }

    /// A targeted warning fix splices the replacement into one node and re-renders, so the
    /// bytes around the node survive exactly — a one-node diff, not a rewrite.
    #[tokio::test]
    async fn targeted_warning_fix_writes_a_one_node_diff() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("a.cpp");
        let source = "void f() {\n    int a = 1;\n    int dead = 2;\n    return;\n}\n";
        std::fs::write(&file, source).unwrap();

        let mut warnings = WarningsByFile::new();
        warnings.insert(
            "a.cpp".to_string(),
            vec![Diagnostic {
                message: "Value stored to 'dead' is never read [deadcode.DeadStores]".to_string(),
                line: Some(3),
                column: Some(9),
            }],
        );

        let driver = FakeDriver::new(vec![errs(&[])])
            .with_warnings(vec![warnings, WarningsByFile::new()])
            .proposing_warning_edit("a.cpp", "int dead = 3;");

        let report = run_autofix_inner(&driver, &[tmp.path().to_path_buf()], 5, true).await;

        assert!(report.success, "{report:?}");
        assert_eq!(report.warning_rounds, 1, "{report:?}");
        assert_eq!(report.warnings_fixed, vec!["a.cpp"]);
        assert!(report.prompt_tokens_estimate > 0, "{report:?}");
        assert!(report.completion_tokens_estimate > 0, "{report:?}");
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "void f() {\n    int a = 1;\n    int dead = 3;\n    return;\n}\n"
        );
    }

    /// The server's real token usage, when the driver captured it, replaces the chars/4
    /// estimate in the report — the drop-in home the plumbing was built for.
    #[tokio::test]
    async fn real_usage_replaces_the_estimate_in_the_report() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("a.cpp");
        let source = "void f() {\n    int a = 1;\n    int dead = 2;\n    return;\n}\n";
        std::fs::write(&file, source).unwrap();

        let mut warnings = WarningsByFile::new();
        warnings.insert(
            "a.cpp".to_string(),
            vec![Diagnostic {
                message: "Value stored to 'dead' is never read [deadcode.DeadStores]".to_string(),
                line: Some(3),
                column: Some(9),
            }],
        );

        let driver = FakeDriver::new(vec![errs(&[])])
            .with_warnings(vec![warnings, WarningsByFile::new()])
            .proposing_warning_edit("a.cpp", "int dead = 3;")
            .with_usage(LlmUsage {
                prompt_tokens: 100,
                completion_tokens: 20,
            });

        let report = run_autofix_inner(&driver, &[tmp.path().to_path_buf()], 5, true).await;

        assert!(report.success, "{report:?}");
        assert_eq!(report.prompt_tokens_estimate, 100, "{report:?}");
        assert_eq!(report.completion_tokens_estimate, 20, "{report:?}");
    }

    /// A deletion is a fix: the coordinator normalises a comment-only answer to `""`, and for a
    /// span target that empty replacement must reach `apply` and remove the node — not be
    /// skipped as a failed answer (which is what the whole-file guard did to it), and not be
    /// spliced in as prose.
    #[tokio::test]
    async fn a_comment_only_warning_fix_deletes_the_node() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("a.cpp");
        let source = "void f() {\n    int a = 1;\n    int dead = 2;\n    return;\n}\n";
        std::fs::write(&file, source).unwrap();

        let mut warnings = WarningsByFile::new();
        warnings.insert(
            "a.cpp".to_string(),
            vec![Diagnostic {
                message: "Value stored to 'dead' is never read [deadcode.DeadStores]".to_string(),
                line: Some(3),
                column: Some(9),
            }],
        );

        // `""` is what `propose_warning_edit_for` hands over for `// dead` (or an empty block):
        // `is_code_free` collapses both, so this is the answer that reaches the splice.
        let driver = FakeDriver::new(vec![errs(&[])])
            .with_warnings(vec![warnings, WarningsByFile::new()])
            .proposing_warning_edit("a.cpp", "")
            .with_usage(LlmUsage {
                prompt_tokens: 189,
                completion_tokens: 5,
            });

        let report = run_autofix_inner(&driver, &[tmp.path().to_path_buf()], 5, true).await;

        assert!(report.success, "{report:?}");
        assert_eq!(report.warning_rounds, 1, "{report:?}");
        assert_eq!(report.warnings_fixed, vec!["a.cpp"]);
        // The delete is still a billed call, so its real usage is still counted.
        assert_eq!(report.prompt_tokens_estimate, 189, "{report:?}");
        assert_eq!(report.completion_tokens_estimate, 5, "{report:?}");
        let written = std::fs::read_to_string(&file).unwrap();
        assert!(
            !written.contains("dead"),
            "the node must be gone, not commented out: {written:?}"
        );
        assert_eq!(written, "void f() {\n    int a = 1;\n    return;\n}\n");
    }

    /// A replacement that does not parse is refused by the printer: the file is left as it
    /// was, and the run reports failure rather than committing a broken edit.
    #[tokio::test]
    async fn targeted_warning_fix_refuses_a_replacement_that_does_not_parse() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("a.cpp");
        let source = "void f() {\n    int a = 1;\n    int dead = 2;\n    return;\n}\n";
        std::fs::write(&file, source).unwrap();

        let mut warnings = WarningsByFile::new();
        warnings.insert(
            "a.cpp".to_string(),
            vec![Diagnostic {
                message: "Value stored to 'dead' is never read [deadcode.DeadStores]".to_string(),
                line: Some(3),
                column: Some(9),
            }],
        );

        let driver = FakeDriver::new(vec![errs(&[])])
            .with_warnings(vec![warnings.clone(), warnings])
            .proposing_warning_edit("a.cpp", "((((");

        let report = run_autofix_inner(&driver, &[tmp.path().to_path_buf()], 5, true).await;

        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            source,
            "a broken replacement must not be written: {report:?}"
        );
        assert_eq!(report.files_skipped, vec!["a.cpp"], "{report:?}");
        assert!(report.warnings_fixed.is_empty(), "{report:?}");
    }

    /// A warning fix that breaks the build is rolled back and reported.
    #[tokio::test]
    async fn rolls_back_a_warning_fix_that_breaks_the_build() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("a.cpp");
        let original = "void f() { int x = 1; }\n";
        std::fs::write(&file, original).unwrap();

        let warned = warns(&[("a.cpp", "deadcode.DeadStores")]);
        // The re-measure after the fix reports an ERROR → the edit must be undone.
        let driver = FakeDriver::new(vec![errs(&[]), errs(&[("a.cpp", 1)])])
            .with_warnings(vec![warned.clone(), warned.clone()])
            .proposing_warning_fix("a.cpp", "void f() { int ; }\n");

        let report = run_autofix(&driver, &[tmp.path().to_path_buf()], 5).await;

        assert!(report.warnings_fixed.is_empty(), "{report:?}");
        assert_eq!(report.warnings_reverted, vec!["a.cpp"]);
        assert_eq!(report.safe_warnings_after, 1, "the warning is still there");
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            original,
            "the pre-run bytes must be back"
        );
    }

    /// Warnings that need judgement are reported, never rewritten.
    #[tokio::test]
    async fn leaves_judgement_warnings_for_review() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("a.cpp");
        let original = "void f(int *p) { *p = 1; }\n";
        std::fs::write(&file, original).unwrap();

        let driver = FakeDriver::new(vec![errs(&[])]).with_warnings(vec![warns(&[
            ("a.cpp", "core.NullDereference"),
            ("b.cpp", "-Wsign-compare"),
        ])]);

        let report = run_autofix(&driver, &[tmp.path().to_path_buf()], 5).await;

        assert_eq!(report.safe_warnings_before, 0);
        assert_eq!(report.safe_warnings_after, 0);
        assert_eq!(
            report.warning_rounds, 0,
            "nothing may be attempted: {report:?}"
        );
        assert!(report.warnings_fixed.is_empty());
        assert_eq!(report.warnings_held.len(), 2, "{:?}", report.warnings_held);
        assert!(report
            .warnings_held
            .iter()
            .any(|w| w.contains("NullDereference")));
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            original,
            "the file must be untouched"
        );
        assert!(
            report.summary().contains("left for review"),
            "the summary must surface them: {}",
            report.summary()
        );
    }

    /// **A build that never completed is not a clean tree.** `success` is `errors_after == 0`, and a
    /// build that fails before it reads a file leaves no error to count — a missing toolchain, an
    /// unconfigured tree, `cmake --build build` where `idf.py build` was wanted. The report carries
    /// the build's own exit as well, and the summary leads with it: this is the structure a run with no
    /// `build/` directory anywhere produced, and it read "✓ compiles".
    #[test]
    fn a_build_that_never_completed_is_not_reported_as_compiles() {
        let failed = AutofixReport {
            build_ok: Some(false),
            ..AutofixReport::default()
        };
        let summary = failed.summary();
        assert!(
            summary.contains("the build itself did not complete"),
            "the build's own exit must be named: {summary}"
        );
        assert!(
            summary.contains("the build did not complete — no compiler error was reported"),
            "and the result line must not read as a clean tree: {summary}"
        );

        // The other half: a build that did complete still names what it wrote.
        let compiled = AutofixReport {
            success: true,
            build_ok: Some(true),
            artifact: Some("build/app.bin".to_string()),
            ..AutofixReport::default()
        };
        assert!(
            compiled.summary().contains("built:    build/app.bin"),
            "{}",
            compiled.summary()
        );
    }

    #[test]
    fn resolve_source_path_handles_build_dir_relative_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        let build = root.join("build-rpi5");
        std::fs::create_dir_all(&build).unwrap();
        std::fs::create_dir_all(root.join("app")).unwrap();
        std::fs::write(root.join("app/main.cpp"), "int x;\n").unwrap();

        // Compilers report paths relative to the directory the build ran in.
        let resolved = resolve_source_path("../app/main.cpp", &[root.clone(), build.clone()])
            .expect("resolves via the build dir");
        assert!(resolved.ends_with("app/main.cpp"), "{resolved:?}");
        // Absolute paths win outright.
        let abs = root.join("app/main.cpp");
        assert_eq!(
            resolve_source_path(abs.to_str().unwrap(), &[]).unwrap(),
            abs
        );
        // Unknown files are reported, never invented.
        assert!(resolve_source_path("nope.cpp", &[root]).is_none());
    }

    /// Opt-in: the real cross build reports compiler paths relative to the build
    /// directory (`../app/main.cpp` from `build-rpi5`), so the base resolution
    /// must actually reach the source — otherwise the loop would "skip" every
    /// file and quietly do nothing.
    ///
    /// Run with: SPIRE_AI_TRAPS_INTEGRATION=/abs/path/ai-traps cargo test …
    #[test]
    fn real_ai_traps_paths_resolve_through_the_build_dir() {
        let Ok(root) = std::env::var("SPIRE_AI_TRAPS_INTEGRATION") else {
            eprintln!("skipped: set SPIRE_AI_TRAPS_INTEGRATION=/abs/path/ai-traps");
            return;
        };
        let root = PathBuf::from(root);
        // The UI passes the subproject path; the build lives at the project root.
        assert_eq!(
            find_project_root(&root.join("app")),
            root,
            "a subproject path must resolve to the project root"
        );
        let bases = diagnostic_bases(&root);
        assert!(
            resolve_source_path("../app/main.cpp", &bases).is_some(),
            "the cross build's relative paths must resolve: {bases:?}"
        );
    }

    /// The artifact a successful build wrote is **discovered**, not guessed from the target's
    /// name: ESP-IDF writes `<project>.bin` (and `.elf`) into `build/`, and a nested image (the
    /// bootloader) must not win.
    #[test]
    fn built_artifact_finds_the_image_a_build_wrote() {
        let tmp = tempfile::tempdir().unwrap();
        let build = tmp.path().join("build");
        std::fs::create_dir_all(build.join("bootloader")).unwrap();
        std::fs::write(build.join("bootloader/bootloader.bin"), b"x").unwrap();
        std::fs::write(build.join("app.bin"), b"x").unwrap();
        std::fs::write(build.join("app.elf"), b"x").unwrap();

        assert_eq!(
            built_artifact(tmp.path(), "m5stack-core-s3"),
            Some(build.join("app.bin")),
            "the top-level .bin is the image a board is flashed with"
        );
        assert_eq!(
            built_artifact(tmp.path(), ""),
            Some(build.join("app.bin")),
            "a run that named no platform still finds the default build directory"
        );
    }

    /// A successful build that wrote nothing names nothing — a guessed path is worse than none.
    #[test]
    fn built_artifact_is_none_when_nothing_was_written() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(built_artifact(tmp.path(), "host"), None);
    }

    #[test]
    fn a_fix_must_strictly_reduce_the_error_count_to_be_kept() {
        assert!(!should_revert(3, 0), "3 → 0 is an improvement");
        assert!(!should_revert(3, 1), "3 → 1 is an improvement");
        assert!(should_revert(3, 3), "no progress is rolled back");
        assert!(should_revert(3, 5), "a regression is rolled back");
    }

    /// The build lives at the project root, but the UI passes a subproject path.
    #[test]
    fn find_project_root_walks_up_to_the_build_owner() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("proj");
        std::fs::create_dir_all(root.join("build-rpi5")).unwrap();
        std::fs::create_dir_all(root.join("app")).unwrap();

        assert_eq!(find_project_root(&root.join("app")), root);
        assert_eq!(find_project_root(&root), root);
        // Neither a build dir nor a marker above it → the path itself.
        let loose = tmp.path().join("loose");
        std::fs::create_dir_all(&loose).unwrap();
        assert_eq!(find_project_root(&loose), loose);
    }

    #[test]
    fn diagnostic_bases_cover_the_root_and_every_build_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("proj");
        for d in ["build-rpi5", "build-a7s", "app"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        let bases = diagnostic_bases(&root);
        assert_eq!(bases.len(), 3, "root + the two build dirs: {bases:?}");
        assert_eq!(bases[0], root);
        assert!(bases.iter().any(|b| b.ends_with("build-rpi5")));
        assert!(bases.iter().any(|b| b.ends_with("build-a7s")));
        assert!(!bases.iter().any(|b| b.ends_with("app")), "{bases:?}");
    }

    #[test]
    fn derive_platform_prefers_the_target_name_then_the_only_build_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("proj");
        for d in ["build-rpi5", "build-rock3c", "builddir", "build"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        // Only `build-<id>` names are platforms (`builddir`/`build` are not).
        assert_eq!(
            platform_build_dirs(&root),
            vec!["rock3c".to_string(), "rpi5".to_string()]
        );

        // A target that names its platform resolves it…
        assert_eq!(
            derive_platform(&root, Some("ai-trap-rpi5")).as_deref(),
            Some("rpi5")
        );
        assert_eq!(
            derive_platform(&root, Some("ai-trap-rock3c")).as_deref(),
            Some("rock3c")
        );

        // …but with several candidates and no usable target we refuse to guess.
        assert_eq!(derive_platform(&root, Some("something-else")), None);
        assert_eq!(derive_platform(&root, None), None);

        // A project with exactly one build dir needs no target at all.
        let only = tmp.path().join("only");
        std::fs::create_dir_all(only.join("build-rpi5")).unwrap();
        assert_eq!(derive_platform(&only, None).as_deref(), Some("rpi5"));
    }

    #[test]
    fn resolve_platform_refuses_to_guess_between_several_builds() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("proj");
        for d in ["build-rpi5", "build-rock3c"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        // An explicit selection always wins…
        assert_eq!(
            resolve_platform(&root, Some("rpi5"), Some("ai-trap-rock3c"))
                .unwrap()
                .as_deref(),
            Some("rpi5")
        );
        // …then the build target name…
        assert_eq!(
            resolve_platform(&root, None, Some("ai-trap-rock3c"))
                .unwrap()
                .as_deref(),
            Some("rock3c")
        );
        // …and with several candidates and no usable hint we refuse, saying what
        // the user can choose.
        let err = resolve_platform(&root, None, None).expect_err("must refuse rather than guess");
        assert!(err.contains("no platform selected"), "{err}");
        assert!(err.contains("rpi5"), "must list the candidates: {err}");
        assert!(err.contains("Nothing was changed"), "{err}");

        // A single configured build needs no hint at all.
        let only = tmp.path().join("only");
        std::fs::create_dir_all(only.join("build-a7s")).unwrap();
        assert_eq!(
            resolve_platform(&only, None, None).unwrap().as_deref(),
            Some("a7s")
        );
        // No configured builds: discovery handles it.
        let bare = tmp.path().join("bare");
        std::fs::create_dir_all(&bare).unwrap();
        assert_eq!(resolve_platform(&bare, None, None).unwrap(), None);
    }

    /// Opt-in: against the real project, a run with no platform must REFUSE rather
    /// than verify against whichever build dir discovery returns first, and a
    /// build-target name must resolve its platform.
    ///
    /// Run with: SPIRE_AI_TRAPS_INTEGRATION=/abs/path/ai-traps cargo test …
    #[test]
    fn real_ai_traps_platform_resolution() {
        let Ok(root) = std::env::var("SPIRE_AI_TRAPS_INTEGRATION") else {
            eprintln!("skipped: set SPIRE_AI_TRAPS_INTEGRATION=/abs/path/ai-traps");
            return;
        };
        let root = PathBuf::from(root);
        let platforms = platform_build_dirs(&root);
        if platforms.len() > 1 {
            let err = resolve_platform(&root, None, None)
                .expect_err("several configured builds must refuse, not guess");
            assert!(err.contains("no platform selected"), "{err}");
        }
        // The rpi5 executable target names its platform (ai-trap-rpi5 → rpi5).
        assert_eq!(
            resolve_platform(&root, None, Some("ai-trap-rpi5"))
                .unwrap()
                .as_deref(),
            Some("rpi5")
        );
        assert_eq!(
            resolve_platform(&root, Some("rpi5"), None)
                .unwrap()
                .as_deref(),
            Some("rpi5")
        );
    }

    /// The loop's input is COMPILE errors only.
    ///
    /// A stale lint pass had left hundreds of `file not found` entries for other
    /// platforms' sources; reading them made "Fix & Verify" claim errors on files
    /// the build never compiles (and then reported them as unfixable).
    #[test]
    fn build_errors_from_ignores_everything_but_build_errors() {
        let diags = [
            diag("build", "error", "a.cpp", "boom"),
            // Stale lint findings for another platform's sources: never fix targets.
            diag(
                "lint",
                "error",
                "../hal/implementations/rock3c/x.cpp",
                "fatal error: 'x' file not found",
            ),
            diag("lint", "warning", "a.cpp", "dead store"),
            diag("fix", "error", "b.cpp", "leftover"),
            diag("analyze", "error", "c.cpp", "leftover"),
            // Build warnings and contentless entries are not fixable errors either.
            diag("build", "warning", "w.cpp", "unused"),
            diag("build", "error", "", "no file"),
            diag("build", "error", "e.cpp", "   "),
            // A second error in the same file is grouped, not duplicated.
            diag("build", "error", "a.cpp", "boom2"),
        ];

        let errors = build_errors_from(&diags);
        assert_eq!(errors.len(), 1, "only build errors qualify: {errors:?}");
        assert_eq!(errors["a.cpp"].len(), 2, "grouped per file: {errors:?}");
        assert!(
            !errors.contains_key("../hal/implementations/rock3c/x.cpp"),
            "another platform's stale lint errors must never be fix targets: {errors:?}"
        );
    }

    /// A round that makes the project worse overall is rolled back completely,
    /// even though the file it rewrote looks "improved" on its own.
    #[tokio::test]
    async fn rolls_back_the_whole_round_when_the_project_gets_worse() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("a.cpp");
        let original = "int broken( ;\n";
        std::fs::write(&file, original).unwrap();

        // a.cpp itself improves (1 → 0), but the round introduces 3 errors elsewhere.
        let driver = FakeDriver::new(vec![
            errs(&[("a.cpp", 1)]),
            errs(&[("b.cpp", 3)]),
            errs(&[("a.cpp", 1)]),
        ])
        .proposing("a.cpp", "int a() { return 0; }\n");

        let report = run_autofix(&driver, &[tmp.path().to_path_buf()], 5).await;

        assert_eq!(report.files_reverted, vec!["a.cpp"]);
        assert!(report.files_fixed.is_empty(), "no net gain: {report:?}");
        assert_eq!(report.rounds, 1);
        assert_eq!(report.errors_after, 1);
        assert!(!report.success);
        assert!(
            report
                .log
                .iter()
                .any(|l| l.contains("made the project worse")),
            "the rollback must be explained: {report:?}"
        );
        // The pre-run bytes are back.
        assert_eq!(std::fs::read_to_string(&file).unwrap(), original);
    }
}
