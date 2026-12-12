// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! `modify/code` — change existing code from the user's own words.
//!
//! The third use of the modify spine ([`crate::modify`]). Where autofix is driven by
//! compiler diagnostics and the HAL cascade by a drift report, this one's prompt is
//! the user's: "make the sampler emit 200 Hz", "rename this flag", "add a timeout".
//!
//! The structure is:
//!
//! 1. one **plan** call — the model reads the prompt and the files in `scope` and
//!    returns a complete rewrite per file;
//! 2. the spine applies them and **verifies** — the project must still build, and the
//!    tests that can run must still pass;
//! 3. anything that made the project worse is **restored byte-for-byte**.
//!
//! ## Verification is layered, and the report says which layer it reached
//!
//! Build and host tests are the gate. Target tests need a board and a live MCP
//! server, so they run only when one is connected — and when they do not, the report
//! says so ([`Verified::HostOnly`], plus a caveat). A run that never reached the
//! hardware is not presented as fully verified.
//!
//! ## One plan, one round
//!
//! A free-text change is a single coherent intent, so the plan is handed to the spine
//! once and never re-derived: a second round would just re-apply the same rewrites.
//! That is also why the round is the unit of judgement — a half-applied plan is not a
//! meaningful outcome, so `accept` keeps every file and `reject_round` decides.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;

use crate::build::autofix::ErrorsByFile;
use crate::modify::{run_modify_loop, ChangeTarget, ModifyDriver, Observation};

/// One file the model wants rewritten, and what it should say afterwards.
#[derive(Debug, Clone)]
pub struct PlannedChange {
    /// Path the backend resolved; used verbatim as the file to write.
    pub file: String,
    /// The complete new contents.
    pub content: String,
}

/// How far verification actually reached on a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verified {
    /// Build and host tests only: no board was connected, so target tests did not run.
    HostOnly,
    /// Build, host tests, and target tests on a real board.
    WithTarget,
}

/// What `modify/code` needs from the outside world.
///
/// Implemented for real by the coordinator (LLM actor + build/test actors); faked in
/// the tests below, which is what keeps the flow's decisions provable without a
/// compiler, a board, or a model.
#[async_trait::async_trait]
pub trait CodeModifyBackend: Send + Sync {
    /// Ask the model for the rewrites.
    ///
    /// Four outcomes, and `run_code_modify` reports each differently:
    ///
    /// - `Ok(Some(changes))` — the model rewrote the file(s); apply them.
    /// - `Ok(None)` — the model answered, but proposed nothing **usable** (an empty reply, a
    ///   rewrite that did not parse, a path outside the scope). A failure to show the user.
    /// - `Err(error)` — the model could not be **asked** at all: the endpoint was unreachable, or
    ///   the request failed in transport. A different failure with a different fix, so it must not
    ///   be reported as the model choosing to propose nothing.
    /// - `Ok(Some(vec![]))` — the model rewrote the file(s) and every rewrite matched what was
    ///   already on disk, so the request is already in effect. A no-op
    ///   ([`ModifyCodeReport::up_to_date`]), not a failure, which is what a re-run against finished
    ///   files must report.
    async fn plan(
        &self,
        prompt: &str,
        scope: &[PathBuf],
    ) -> Result<Option<Vec<PlannedChange>>, String>;

    /// Compile, and return the errors the build reports, grouped by file.
    async fn build(&self) -> ErrorsByFile;

    /// Run the host tests. `None` when there is nothing to run.
    async fn host_tests(&self) -> Option<bool>;

    /// Run the target tests on the connected board. `None` when no board is connected
    /// for the selected platform, which is what makes verification host-only.
    async fn target_tests(&self) -> Option<bool>;

    /// Why the code on disk is **not the unit it claims to be** — the gate's third leg.
    ///
    /// A build and a test cannot tell a unit from a second, unrelated class the same source declares
    /// beside it: the compiler builds the second, the unit's test builds the header's, and the verdict
    /// reads green while nothing was implemented (Stage 4b). Only reading the source's structure can say
    /// so, which is what `idf_projects::redeclared_contract` does. `None` when the source has the
    /// scaffold's structure, and for a backend with no single unit to ask about — a free-text change
    /// rewrites whatever files the model chose.
    fn redeclared_contract(&self) -> Option<String> {
        None
    }

    /// Start a fresh attempt: forget anything the *previous* attempt recorded about why it failed.
    ///
    /// [`run_code_modify_with_retry`] calls this before **every** attempt, so the compiler output it
    /// hands back describes the attempt in hand rather than an earlier one. The coordinator keeps its
    /// last failed build/test output across the whole run — that is what lets the retry read it after
    /// a rollback — and without this an attempt that failed in a *different* way (a build error after
    /// a test failure, or the other way round) would be answered with the stale text. A backend that
    /// keeps no such record ignores it, and the single-attempt [`run_code_modify`] never calls it.
    fn begin_attempt(&self) {}
}

/// The measured state of the project: what compiles, and whether the tests passed.
///
/// The test legs are **pass/fail**, not counts. The build tools report `success` plus
/// free-form output, with no structured failure count to read — and parsing the
/// runner's text would be framework-specific, in the one place where a mis-parse would
/// either hide a regression or invent one. Pass/fail is exactly enough for the only
/// question the loop asks: "did this get worse?" means passed → failed.
#[derive(Debug, Clone, Default, PartialEq)]
struct CodeObs {
    build_errors: ErrorsByFile,
    /// Host tests: `Some(true)` passed, `Some(false)` failed, `None` nothing to run.
    host_tests_passed: Option<bool>,
    /// Target tests: `None` when no board was connected, so they never ran.
    target_tests_passed: Option<bool>,
    /// Why the code on disk is not the unit it claims to be, in the gate's own words (`None` when it
    /// is). The third leg the two above cannot cover: a re-declared contract compiles and passes while
    /// implementing nothing, so a green build and a green test are necessary and not sufficient.
    redeclared: Option<String>,
}

impl Observation for CodeObs {
    fn is_clean(&self) -> bool {
        total(&self.build_errors) == 0
            && self.host_tests_passed != Some(false)
            && self.target_tests_passed != Some(false)
            && self.redeclared.is_none()
    }
}

fn total(errors: &ErrorsByFile) -> usize {
    errors.values().map(|v| v.len()).sum()
}

/// A test leg got worse only when it passed *and then failed*. A leg that never ran
/// cannot have regressed, and treating it as a regression would roll back honest work
/// for want of hardware.
fn worse(before: Option<bool>, after: Option<bool>) -> bool {
    matches!((before, after), (Some(true), Some(false)))
}

/// Render a test leg for the log, distinguishing "passed" from "never ran".
fn show(passed: Option<bool>) -> String {
    match passed {
        Some(true) => "passed".to_string(),
        Some(false) => "FAILED".to_string(),
        None => "not run".to_string(),
    }
}

/// The paths the model chose from the list it was given.
///
/// The scope is a guardrail, not a hint: a reply naming a path outside it — or prose,
/// or a fence — must not produce an edit. Matching is exact after trimming the
/// decorations models like to add (bullets, backticks, quotes), because a near-miss
/// here would mean writing to a file the user did not offer.
pub fn select_files(reply: &str, scope: &[PathBuf]) -> Vec<PathBuf> {
    let mut wanted: Vec<PathBuf> = Vec::new();
    for line in reply.lines() {
        let line = line
            .trim()
            .trim_start_matches(['-', '*', ' '])
            .trim()
            .trim_matches(|c| c == '`' || c == '"' || c == '\'');
        if line.is_empty() || line.eq_ignore_ascii_case("NONE") {
            continue;
        }
        if let Some(path) = scope.iter().find(|p| p.to_string_lossy() == line) {
            if !wanted.contains(path) {
                wanted.push(path.clone());
            }
        }
    }
    wanted
}

/// The files a plan rewrites, from the model's answer or straight from the scope.
///
/// A **free-text** change (`modify/code`) may touch one file of many, so the model chooses from the
/// scope and [`select_files`] filters its answer to it. A **component edit** does not get to choose:
/// its scope is the component's own header, source and test, which are one contract in three files,
/// and a subset of them cannot agree with itself — a run that rewrote two of the three (the model
/// picked two one run and three the next) leaves the third stale and is rolled back whole. So every
/// file in scope is rewritten, and the "which files" question is not asked at all.
pub fn files_to_rewrite(scope: &[PathBuf], reply: &str, whole_scope: bool) -> Vec<PathBuf> {
    if whole_scope {
        scope.to_vec()
    } else {
        select_files(reply, scope)
    }
}

/// The request a *later* file of a plan is rewritten against: the user's instruction, plus the
/// rewrites already planned for the files before it.
///
/// Each file goes through its own single-file rewrite, so the model writing `foo.cpp` never sees
/// the header it wrote a moment earlier — and the two agree only by luck. When they do not, the
/// mismatch is a compile error in whichever came second (a header declaring `value(float*)` while
/// the test calls `value()`), and the whole plan is rolled back for a reason the caller can only
/// guess at. Carrying the earlier rewrites forward makes the first file the contract the rest are
/// written against, which is what the header already is in C++.
///
/// `planned` is **every** rewrite the plan has made, not only the ones that differ from the files —
/// see [`PlanDraft`], which is what keeps the contract and the writes apart. A header that came back
/// byte-identical is still the contract the source beside it is written against; passing only the
/// changed files left the source of an edit whose header was already right with no distinct
/// statement of that header at all.
///
/// Empty `planned` returns `request` unchanged: the first file has nothing yet to agree with.
pub fn plan_context(request: &str, planned: &[PlannedChange]) -> String {
    if planned.is_empty() {
        return request.to_string();
    }
    let mut out = String::new();
    out.push_str(request);
    out.push_str(
        "\n\nAlready planned as part of THIS same change — these files have been rewritten to the \
         definitions below. Keep your rewrite of the current file consistent with their \
         declarations, names, signatures and types; do not invent a different design for the same \
         thing:\n",
    );
    for change in planned {
        out.push_str(&format!(
            "\nFile: {}\n```cpp\n{}\n```\n",
            change.file, change.content
        ));
    }
    out
}

/// The rewrites one plan has produced so far, as the **two different things** they are.
///
/// A rewrite is *written* only when it differs from the file on disk: one that comes back
/// byte-identical is the model saying the file already says what was asked, and writing it again
/// would record an edit that changed nothing (see the caller's `already_matching`).
///
/// It is part of the **contract** either way. The header of a component is written first precisely
/// so the source and the test after it are written against it, and "against it" is
/// [`plan_context`]'s block of the earlier files — so dropping an unchanged one from that list drops
/// the contract itself. That is not hypothetical: an edit whose header needed no change was the case
/// where the source was written with no restatement of the header anywhere in its prompt, and the
/// source named members the header does not declare. The two lists are what stop that from being
/// the same list.
#[derive(Default)]
pub struct PlanDraft {
    /// The rewrites that differ from the files, and so will be written.
    written: Vec<PlannedChange>,
    /// Every rewrite that parsed, in plan order — what the files after them are written against.
    contract: Vec<PlannedChange>,
}

impl PlanDraft {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a rewrite that parsed and passed the structural check.
    ///
    /// Returns whether it differs from `current`. `false` means the file already says what was
    /// asked: it is not a write, but it *is* still the contract for the files after it.
    pub fn record(&mut self, file: &str, current: &str, proposed: &str) -> bool {
        let changed = proposed != current;
        self.contract.push(PlannedChange {
            file: file.to_string(),
            content: proposed.to_string(),
        });
        if changed {
            self.written.push(PlannedChange {
                file: file.to_string(),
                content: proposed.to_string(),
            });
        }
        changed
    }

    /// The request the **next** file is rewritten against: the user's instruction plus every
    /// rewrite so far, changed or not.
    pub fn context(&self, request: &str) -> String {
        plan_context(request, &self.contract)
    }

    /// Whether the plan will write anything at all. A draft that recorded only unchanged rewrites
    /// is empty here, which is what makes the caller report "already up to date" rather than pay
    /// for a build to discover that nothing moved.
    pub fn is_empty(&self) -> bool {
        self.written.is_empty()
    }

    /// Whether any rewrite at all was recorded — an unchanged one counts. This is what tells a plan
    /// that is already in effect from one that produced nothing usable: both will write nothing, and
    /// they mean opposite things to the caller.
    pub fn recorded_any(&self) -> bool {
        !self.contract.is_empty()
    }

    /// The rewrites to hand the spine — only the ones that differ from the files.
    pub fn into_changes(self) -> Vec<PlannedChange> {
        self.written
    }
}

/// Adapts a [`CodeModifyBackend`] and one plan to the modify spine.
struct CodeDriver<'a> {
    backend: &'a dyn CodeModifyBackend,
    /// The plan, handed to the spine once. `targets` takes it, so a second round finds
    /// nothing to do and the loop ends after one.
    plan: Mutex<Option<Vec<ChangeTarget>>>,
    /// The rewrites the plan produced, keyed by target id.
    contents: Mutex<BTreeMap<String, String>>,
    /// The bytes each file had before this run, so a rollback restores them exactly.
    backups: Mutex<BTreeMap<String, String>>,
    /// The round-start measurement, kept for the report's "before" figures.
    before: Mutex<Option<CodeObs>>,
    /// The observation the last round was *judged* on. `reject_round` sees the round's true
    /// "after" — the broken build, before any file is restored. The measurement taken after a
    /// rollback describes the *restored* tree instead, so reading the report off it would hide
    /// both the regression and the compiler messages that explain it.
    judged: Mutex<Option<CodeObs>>,
    /// The latest measurement.
    current: Mutex<CodeObs>,
    /// Whether a measurement has happened yet: the first `verify` must take one.
    measured: Mutex<bool>,
    /// Writes since the previous measurement.
    wrote_since_verify: Mutex<usize>,
    /// Set by a rollback: the disk changed, so the cached measurement is stale and the
    /// next verification has to re-measure rather than hand back the old answer.
    needs_measure: Mutex<bool>,
    report: Mutex<ModifyCodeReport>,
}

impl CodeDriver<'_> {
    fn into_report(self, rounds: usize) -> ModifyCodeReport {
        let mut report = self.report.into_inner().unwrap();
        let before = self.before.into_inner().unwrap().unwrap_or_default();
        let after = self.current.into_inner().unwrap();
        // Speak from the round that was judged, not from wherever the disk settled: a rollback
        // restores the files, so a later measurement describes the *restored* tree — clean, and
        // clueless about why the round failed.
        let judged = self
            .judged
            .into_inner()
            .unwrap()
            .unwrap_or_else(|| after.clone());

        report.rounds = rounds;
        report.build_errors_before = total(&before.build_errors);
        report.build_errors_after = total(&judged.build_errors);
        report.build_error_detail = judged.build_errors.clone();
        report.host_tests_passed_before = before.host_tests_passed;
        report.host_tests_passed_after = judged.host_tests_passed;
        report.target_tests_passed_before = before.target_tests_passed;
        report.target_tests_passed_after = judged.target_tests_passed;

        // Layered verification, stated plainly rather than left to be inferred.
        report.verified = if after.target_tests_passed.is_some() {
            Verified::WithTarget
        } else {
            Verified::HostOnly
        };
        if after.target_tests_passed.is_none() {
            report.caveats.push(
                "no board connected: verified against the host only, target tests not run"
                    .to_string(),
            );
        }
        if after.host_tests_passed.is_none() {
            report
                .caveats
                .push("no host tests to run for this project".to_string());
        }
        // The third leg says **why** a green build was still not the answer, in the gate's own words.
        // `caveats` is what `summary()` and the edit record carry, so a rejection the compiler cannot
        // explain does not read as a shrug.
        if let Some(why) = &judged.redeclared {
            report
                .caveats
                .push(format!("the answer was not this unit: {why}"));
        }

        // `success` means "the change the user asked for landed", not merely "the project is
        // healthy": a rolled-back change leaves a healthy project and did NOT do what was
        // asked, so a green tick for it would be a lie. The unit tests always meant this —
        // the fake kept re-reporting the broken state, so reality disagreed with them and
        // nothing noticed until a system test ran the real thing.
        report.success =
            after.is_clean() && report.error.is_none() && !report.files_changed.is_empty();
        report.log.push(match report.verified {
            Verified::WithTarget => "verified: build, host tests, and target tests".to_string(),
            Verified::HostOnly => {
                "verified: build and host tests (target tests not run)".to_string()
            }
        });
        report
    }
}

/// What a `modify/code` run did.
#[derive(Debug, Clone)]
pub struct ModifyCodeReport {
    /// True when the change was KEPT and the project is healthy. A rolled-back change is not
    /// a success, however clean the project it left behind.
    pub success: bool,
    /// How far verification reached. Never overstate this.
    pub verified: Verified,
    /// Rounds that wrote something. Normally 1: a plan is applied as a whole, or not.
    pub rounds: usize,
    pub files_changed: Vec<String>,
    pub files_reverted: Vec<String>,
    pub files_skipped: Vec<String>,
    /// The model rewrote the file(s) and every rewrite matched what was already on disk: the request
    /// is in effect and there was nothing to write. A no-op, not the failure an empty plan otherwise
    /// means — a re-run against files that already say what was asked lands here. `success` is true,
    /// because the requested state does hold, but `files_changed` is empty because nothing moved.
    pub up_to_date: bool,
    pub build_errors_before: usize,
    pub build_errors_after: usize,
    /// The compiler's own messages behind [`Self::build_errors_after`], grouped by file. The count
    /// says *that* the build got worse; this says *why*, which is the only thing a retry — or the
    /// person reading the report — can act on. Empty when the judged build was clean.
    pub build_error_detail: ErrorsByFile,
    pub host_tests_passed_before: Option<bool>,
    pub host_tests_passed_after: Option<bool>,
    pub target_tests_passed_before: Option<bool>,
    pub target_tests_passed_after: Option<bool>,
    /// What could not be checked, in the user's words.
    pub caveats: Vec<String>,
    pub log: Vec<String>,
    /// Set when the run could not start, the model could not be reached, or the model proposed
    /// nothing. `summary()` is where the three are told apart.
    pub error: Option<String>,
}

impl ModifyCodeReport {
    fn new() -> Self {
        Self {
            success: false,
            verified: Verified::HostOnly,
            rounds: 0,
            files_changed: Vec::new(),
            files_reverted: Vec::new(),
            files_skipped: Vec::new(),
            up_to_date: false,
            build_errors_before: 0,
            build_errors_after: 0,
            build_error_detail: ErrorsByFile::new(),
            host_tests_passed_before: None,
            host_tests_passed_after: None,
            target_tests_passed_before: None,
            target_tests_passed_after: None,
            caveats: Vec::new(),
            log: Vec::new(),
            error: None,
        }
    }

    /// Human-readable result, for the UI's result pane.
    pub fn summary(&self) -> String {
        let mut out = String::new();
        if let Some(error) = &self.error {
            out.push_str(&format!("Modify: {error}\n"));
        }
        // A no-op has nothing else to say: the verify figures below describe a measurement that was
        // never taken (the disk did not change), and printing them "0 → 0, not run → not run" would
        // dress the no-op up as a verified run.
        if self.up_to_date {
            out.push_str(
                "already up to date: the file(s) already say what was asked; nothing written\n",
            );
            return out;
        }
        if !self.files_changed.is_empty() {
            out.push_str(&format!(
                "changed:\n  {}\n",
                self.files_changed.join("\n  ")
            ));
        }
        if !self.files_reverted.is_empty() {
            out.push_str(&format!(
                "rolled back (the project got worse):\n  {}\n",
                self.files_reverted.join("\n  ")
            ));
        }
        if !self.files_skipped.is_empty() {
            out.push_str(&format!(
                "skipped:\n  {}\n",
                self.files_skipped.join("\n  ")
            ));
        }
        out.push_str(&format!(
            "verify: build {} → {} error(s), host tests {} → {}, target tests {} → {}\n",
            self.build_errors_before,
            self.build_errors_after,
            show(self.host_tests_passed_before),
            show(self.host_tests_passed_after),
            show(self.target_tests_passed_before),
            show(self.target_tests_passed_after),
        ));
        // The counts above say the build broke; these lines are what it said when it did. Without
        // them a rolled-back edit is a change that "was not kept" for no stated reason.
        if !self.build_error_detail.is_empty() {
            out.push_str("compile errors:\n");
            for (file, errors) in &self.build_error_detail {
                for error in errors {
                    out.push_str(&format!("  {file}: {}\n", error.message));
                }
            }
        }
        for caveat in &self.caveats {
            out.push_str(&format!("note: {caveat}\n"));
        }
        out
    }
}

/// The report of a run that has not happened yet: nothing written, nothing measured.
///
/// Public through `Default` rather than by opening `new()` up, because the *empty* report is a
/// meaningful value outside this module — a reader that has been handed a rejection and wants to
/// describe it, or a test that states one, needs the structure without having run the spine.
impl Default for ModifyCodeReport {
    fn default() -> Self {
        Self::new()
    }
}

impl ModifyDriver for CodeDriver<'_> {
    type Obs = CodeObs;

    fn targets(&self) -> Vec<ChangeTarget> {
        // Taken, not re-derived: the plan is one intent, applied once. The next round
        // therefore finds nothing to do and the loop ends.
        self.plan.lock().unwrap().take().unwrap_or_default()
    }

    async fn propose(&self, target: &ChangeTarget) -> Option<String> {
        self.contents.lock().unwrap().get(&target.id).cloned()
    }

    async fn verify(&self) -> CodeObs {
        let wrote = {
            let mut w = self.wrote_since_verify.lock().unwrap();
            let n = *w;
            *w = 0;
            n
        };
        let stale = {
            let mut s = self.needs_measure.lock().unwrap();
            let v = *s;
            *s = false;
            v
        };
        let measured = {
            let mut m = self.measured.lock().unwrap();
            let v = *m;
            *m = true;
            v
        };
        // Re-running the build and the tests costs minutes; doing it to be told the
        // same answer as last time costs them for nothing. Re-measure only when the
        // disk has changed since the last measurement.
        if measured && wrote == 0 && !stale {
            return self.current.lock().unwrap().clone();
        }
        let obs = CodeObs {
            build_errors: self.backend.build().await,
            host_tests_passed: self.backend.host_tests().await,
            target_tests_passed: self.backend.target_tests().await,
            // Read **after** the build and the tests, from the bytes they built: the normalizer and
            // the fold have already run by the time a fill reaches disk, so this judges what the test
            // judged rather than the model's raw reply.
            redeclared: self.backend.redeclared_contract(),
        };
        {
            let mut before = self.before.lock().unwrap();
            if before.is_none() {
                *before = Some(obs.clone());
            }
        }
        *self.current.lock().unwrap() = obs.clone();
        obs
    }

    fn accept(&self, target: &ChangeTarget, _before: &CodeObs, _after: &CodeObs) -> bool {
        // A plan is one intent, so the verdict belongs to the round: a file the spine
        // keeps is simply recorded here. `reject_round` makes the real decision.
        let mut report = self.report.lock().unwrap();
        if !report.files_changed.iter().any(|f| f == &target.id) {
            report.files_changed.push(target.id.clone());
        }
        true
    }

    fn reject_round(&self, before: &CodeObs, after: &CodeObs) -> bool {
        let build_worse = total(&after.build_errors) > total(&before.build_errors);
        let host_worse = worse(before.host_tests_passed, after.host_tests_passed);
        let target_worse = worse(before.target_tests_passed, after.target_tests_passed);
        // The **third leg**: a source that turns the unit into a second, unrelated class compiles and
        // passes while implementing nothing (Stage 4b). A green build is therefore not the question —
        // `is it still the unit?` is, and an answer that stopped being one is worse however well it
        // compiles. The fold runs before this is measured (see the component backend), so a structure that
        // could be repaired mechanically is repaired; only an answer that is *still* not the unit
        // reaches here.
        let structure_worse = before.redeclared.is_none() && after.redeclared.is_some();
        // Remember what this round ended on, before a rollback restores the files. The report is
        // written from here, so "build 0 → 2 error(s)" — and the messages behind it — survive the
        // revert that removes the broken code from the disk.
        *self.judged.lock().unwrap() = Some(after.clone());
        if !(build_worse || host_worse || target_worse || structure_worse) {
            return false;
        }
        let mut report = self.report.lock().unwrap();
        report.log.push(format!(
            "rolled back: build errors {} → {}, host tests {} → {}, target tests {} → {}",
            total(&before.build_errors),
            total(&after.build_errors),
            show(before.host_tests_passed),
            show(after.host_tests_passed),
            show(before.target_tests_passed),
            show(after.target_tests_passed),
        ));
        if structure_worse {
            report.log.push(format!(
                "rolled back: the answer was not the unit — {}",
                after
                    .redeclared
                    .as_deref()
                    .unwrap_or("it re-declares the contract")
            ));
        }
        true
    }

    async fn apply(&self, target: &ChangeTarget, content: &str) -> Result<(), String> {
        // Read the original before the model's version replaces it.
        {
            let mut backups = self.backups.lock().unwrap();
            if !backups.contains_key(&target.id) {
                let orig = std::fs::read_to_string(&target.path)
                    .map_err(|e| format!("cannot read ({e})"))?;
                backups.insert(target.id.clone(), orig);
            }
        }
        std::fs::write(&target.path, content).map_err(|e| format!("write failed ({e})"))?;
        *self.wrote_since_verify.lock().unwrap() += 1;
        Ok(())
    }

    async fn revert(&self, target: &ChangeTarget) -> Result<(), String> {
        // Restore, then **prove** it. A rollback that silently leaves the model's bytes behind is
        // worse than one that fails loudly: the next run would measure the rejected code as its
        // baseline, and a change that is no worse could then be *kept* on top of it. A batch
        // regeneration showed exactly that structure — a run reported `files_reverted`, and the next
        // run's baseline host test failed on the rejected test's own assertion — so the write is
        // checked and a missing original is an error rather than a shrug.
        let Some(original) = self.backups.lock().unwrap().get(&target.id).cloned() else {
            return Err(format!(
                "{} has no original to restore: nothing was read before it was written",
                target.id
            ));
        };
        std::fs::write(&target.path, &original)
            .map_err(|e| format!("cannot restore {} ({e})", target.id))?;
        let restored = std::fs::read_to_string(&target.path)
            .map_err(|e| format!("cannot read {} back ({e})", target.id))?;
        if restored != original {
            return Err(format!(
                "{} did not come back byte-for-byte after its write failed the gate",
                target.id
            ));
        }
        let mut report = self.report.lock().unwrap();
        if !report.files_reverted.iter().any(|f| f == &target.id) {
            report.files_reverted.push(target.id.clone());
        }
        drop(report);
        // The file is back to its original bytes, so the cached measurement no longer
        // describes the disk.
        *self.needs_measure.lock().unwrap() = true;
        Ok(())
    }
}

/// Run `modify/code`: plan once, apply, verify, keep or roll back.
///
/// `scope` is what the model may consider — the project, or the user's selection.
/// `max_rounds` bounds the work, though a plan is a single intent and normally lands
/// in one round.
pub async fn run_code_modify(
    backend: &dyn CodeModifyBackend,
    prompt: &str,
    scope: &[PathBuf],
    max_rounds: usize,
) -> ModifyCodeReport {
    let mut report = ModifyCodeReport::new();

    let plan = match backend.plan(prompt, scope).await {
        Ok(Some(plan)) => plan,
        Ok(None) => {
            report.error = Some("the model proposed no changes; nothing was written".to_string());
            return report;
        }
        // The model was never reached. Calling that "proposed no changes" would blame the model
        // for a transport failure and hide the one detail — the error — that says what to fix.
        Err(error) => {
            report.error = Some(format!(
                "the model could not be reached ({error}); nothing was written"
            ));
            return report;
        }
    };
    if plan.is_empty() {
        // The model rewrote the file(s) and every rewrite matched what is already on disk, so the
        // request is in effect and there is nothing to write — and nothing to verify, because the
        // disk is unchanged. A no-op: reporting the failure above would misdescribe work the model
        // did correctly. See `CodeModifyBackend::plan` for the empty-list contract.
        report.up_to_date = true;
        report.success = true;
        report
            .log
            .push("already up to date: nothing to write".to_string());
        return report;
    }

    let mut targets = Vec::new();
    let mut contents = BTreeMap::new();
    for change in plan {
        if change.content.trim().is_empty() {
            report.files_skipped.push(change.file.clone());
            report
                .log
                .push(format!("skip {}: the plan was empty", change.file));
            continue;
        }
        contents.insert(change.file.clone(), change.content);
        targets.push(ChangeTarget::new(
            change.file.clone(),
            PathBuf::from(&change.file),
        ));
    }
    if targets.is_empty() {
        report.error =
            Some("the model proposed no usable changes; nothing was written".to_string());
        return report;
    }
    report.log.push(format!("plan: {} file(s)", targets.len()));

    let driver = CodeDriver {
        backend,
        plan: Mutex::new(Some(targets)),
        contents: Mutex::new(contents),
        backups: Mutex::new(BTreeMap::new()),
        before: Mutex::new(None),
        judged: Mutex::new(None),
        current: Mutex::new(CodeObs::default()),
        measured: Mutex::new(false),
        wrote_since_verify: Mutex::new(0),
        needs_measure: Mutex::new(false),
        report: Mutex::new(report),
    };
    let spine = run_modify_loop(&driver, max_rounds).await;
    driver.into_report(spine.rounds)
}

/// How much of a compiler's or a test runner's output is folded back into a retry prompt. Long
/// enough to carry several diagnostics; short enough that the prompt still reads as a request about
/// the code rather than a log dump.
const RETRY_FEEDBACK_LIMIT: usize = 8_000;

/// The prompt a rejected attempt is re-asked with: the original request, then the gate's own words.
///
/// The model is not asked to guess what went wrong — the compiler (or `ctest`) says it in the text
/// below, and a layout that padding made wrong is exactly the kind of failure whose fix the error
/// names. A function of its own so the wording is pinned by a test rather than by the caller.
pub fn retry_prompt(request: &str, failure: &str) -> String {
    let failure = if failure.chars().count() > RETRY_FEEDBACK_LIMIT {
        let head: String = failure.chars().take(RETRY_FEEDBACK_LIMIT).collect();
        format!("{head}\n… (truncated)")
    } else {
        failure.to_string()
    };
    format!(
        "{request}\n\n## The previous attempt was rejected\n\n\
         This is the same request again: the previous attempt was written to the files and then \
         rejected by the gate, because it did not pass it — it did not compile, its test failed, or \
         it was not this unit. Below are the gate's own words: they name what is wrong. Rewrite the \
         file(s) so they compile, their test passes, and they stay this unit, keeping everything else \
         about this unit as the request above says.\n\n\
         ```\n{failure}\n```\n"
    )
}

/// Run [`run_code_modify`], re-asking the model when the gate **rejects the code** — not when the
/// model cannot be reached.
///
/// One plan is one intent, so a rejection is normally the end: [`run_code_modify`] rolls back and the
/// run fails. But the rejections that recur are *mechanical* — a record laid out as a struct and
/// `static_assert`ed against a size that padding makes wrong — and the compiler names the fix. Handing
/// that message back is the difference between a roll of the dice and a correction: the model is given
/// the sentence that says what is wrong, instead of re-deriving a layout it had no reliable notion of
/// the first time.
///
/// `failure_feedback` is read **after** a rejected attempt and only then, and it is the backend's own
/// record of what the compiler or the test runner said (see [`CodeModifyBackend::begin_attempt`],
/// which is what keeps that record describing the attempt in hand). Three outcomes are returned
/// unchanged and never retried, because a second prompt cannot fix any of them: a run that landed on
/// its first attempt, one the model could not be asked at all (a transport error), and one that
/// proposed nothing. `max_attempts` counts the first attempt, and a run that cannot converge returns
/// the last attempt's report — with the compiler's words still on it — rather than nothing.
pub async fn run_code_modify_with_retry(
    backend: &dyn CodeModifyBackend,
    prompt: &str,
    scope: &[PathBuf],
    max_attempts: usize,
    failure_feedback: impl Fn() -> Option<String>,
) -> ModifyCodeReport {
    let attempts = max_attempts.max(1);
    let mut asked = prompt.to_string();
    let mut attempt = 1;
    loop {
        // A clean slate for this attempt's record, so a failure is read as *this* one's.
        backend.begin_attempt();
        let report = run_code_modify(backend, &asked, scope, 1).await;
        // Retry only a **code** rejection: the files were written, the gate judged them worse, and
        // they were rolled back. A transport error (`report.error`) and a plan that proposed nothing
        // are not things another prompt can fix.
        let rejected_by_the_gate =
            !report.success && report.error.is_none() && !report.files_reverted.is_empty();
        if !rejected_by_the_gate || attempt >= attempts {
            return report;
        }
        let Some(failure) = failure_feedback() else {
            return report;
        };
        attempt += 1;
        asked = retry_prompt(prompt, &failure);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Scripts a run's measurements and supplies a plan.
    ///
    /// Each call returns the current head; the head advances only while something is
    /// left behind it, so a run that measures *more* often than it should sees the last
    /// scripted answer again rather than a panic. The build counter is what makes an
    /// over-eager verification visible.
    struct Fake {
        plan: Result<Option<Vec<PlannedChange>>, String>,
        builds: Mutex<Vec<ErrorsByFile>>,
        host: Mutex<Vec<Option<bool>>>,
        target: Mutex<Vec<Option<bool>>>,
        /// What the gate's third leg says on each measurement: `None` is the unit's own structure, `Some`
        /// is the refusal. Empty means "always the unit", which is what most tests want.
        redeclared: Mutex<Vec<Option<String>>>,
        build_calls: Mutex<usize>,
    }

    fn step<T: Clone + Default>(script: &Mutex<Vec<T>>) -> T {
        let mut script = script.lock().unwrap();
        let value = script.first().cloned().unwrap_or_default();
        if script.len() > 1 {
            script.remove(0);
        }
        value
    }

    impl Fake {
        fn new(builds: Vec<ErrorsByFile>) -> Self {
            Self {
                plan: Ok(None),
                builds: Mutex::new(builds),
                host: Mutex::new(Vec::new()),
                target: Mutex::new(Vec::new()),
                redeclared: Mutex::new(Vec::new()),
                build_calls: Mutex::new(0),
            }
        }

        fn planning(mut self, changes: Vec<(String, String)>) -> Self {
            self.plan = Ok(Some(
                changes
                    .into_iter()
                    .map(|(file, content)| PlannedChange { file, content })
                    .collect(),
            ));
            self
        }

        /// A model that could not be asked at all: the endpoint was unreachable, or the request
        /// failed in transport. Different from `new(..)` with no plan, which is a model that
        /// answered and proposed nothing.
        fn unreachable(mut self, error: &str) -> Self {
            self.plan = Err(error.to_string());
            self
        }

        fn hosting(self, host: Vec<Option<bool>>) -> Self {
            *self.host.lock().unwrap() = host;
            self
        }

        fn targeting(self, target: Vec<Option<bool>>) -> Self {
            *self.target.lock().unwrap() = target;
            self
        }

        /// Script the gate's third leg, one entry per measurement.
        fn declaring(self, redeclared: Vec<Option<String>>) -> Self {
            *self.redeclared.lock().unwrap() = redeclared;
            self
        }

        fn build_calls(&self) -> usize {
            *self.build_calls.lock().unwrap()
        }
    }

    #[async_trait::async_trait]
    impl CodeModifyBackend for Fake {
        async fn plan(
            &self,
            _prompt: &str,
            _scope: &[PathBuf],
        ) -> Result<Option<Vec<PlannedChange>>, String> {
            self.plan.clone()
        }

        async fn build(&self) -> ErrorsByFile {
            *self.build_calls.lock().unwrap() += 1;
            step(&self.builds)
        }

        async fn host_tests(&self) -> Option<bool> {
            step(&self.host)
        }

        async fn target_tests(&self) -> Option<bool> {
            step(&self.target)
        }

        fn redeclared_contract(&self) -> Option<String> {
            step(&self.redeclared)
        }
    }

    fn errs(entries: &[(&str, usize)]) -> ErrorsByFile {
        entries
            .iter()
            .map(|(f, n)| {
                (
                    f.to_string(),
                    (0..*n)
                        .map(|i| crate::build::autofix::Diagnostic {
                            message: format!("{f}:{i}:1: error: boom"),
                            line: None,
                            column: None,
                        })
                        .collect(),
                )
            })
            .collect()
    }

    /// A one-file project on disk, plus the file's name as the plan would give it.
    fn project(contents: &str) -> (tempfile::TempDir, PathBuf, String) {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("a.cpp");
        std::fs::write(&file, contents).unwrap();
        let name = file.to_string_lossy().to_string();
        (tmp, file, name)
    }

    /// A change that builds clean and passes the host tests is kept, and the report is
    /// explicit that it was only verified against the host.
    #[tokio::test]
    async fn keeps_a_change_that_builds_and_passes() {
        let (tmp, file, name) = project("int broken;\n");
        let fixed = "int fixed() { return 0; }\n";

        let backend = Fake::new(vec![errs(&[]), errs(&[])])
            .planning(vec![(name.clone(), fixed.to_string())])
            .hosting(vec![Some(true), Some(true)])
            .targeting(vec![None, None]);
        let report = run_code_modify(&backend, "fix it", &[tmp.path().to_path_buf()], 3).await;

        assert!(report.success, "{report:?}");
        assert_eq!(report.verified, Verified::HostOnly);
        assert_eq!(report.files_changed, vec![name]);
        assert!(report.files_reverted.is_empty());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), fixed);
        assert!(
            report
                .caveats
                .iter()
                .any(|c| c.contains("no board connected")),
            "the report must not imply hardware verification: {:?}",
            report.caveats
        );
    }

    /// The whole plan is rolled back when the build gets worse — a free-text change is
    /// one intent, so half of it is not an outcome.
    #[tokio::test]
    async fn rolls_back_a_change_that_breaks_the_build() {
        let (tmp, file, name) = project("int original;\n");

        let backend = Fake::new(vec![errs(&[]), errs(&[("a.cpp", 2)])])
            .planning(vec![(name.clone(), "int broken( ;\n".to_string())])
            .hosting(vec![Some(true), Some(true)])
            .targeting(vec![None, None]);
        let report = run_code_modify(&backend, "break it", &[tmp.path().to_path_buf()], 3).await;

        assert!(!report.success, "{report:?}");
        assert_eq!(report.files_reverted, vec![name]);
        assert!(report.files_changed.is_empty());
        assert_eq!(report.build_errors_before, 0);
        assert_eq!(report.build_errors_after, 2);
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "int original;\n",
            "the original bytes are restored"
        );
    }

    /// The gate's **third leg**, proven on the spine: an answer that compiles and passes while it is
    /// not the unit is rolled back. This is Stage 4b's structure — a source that re-declares its own
    /// class beside the header's — and before this leg it was *kept*: the build was clean and the
    /// test passed because both were the second class's, and nothing was implemented.
    #[tokio::test]
    async fn rolls_back_an_answer_that_is_not_the_unit() {
        let (tmp, file, name) = project("int original;\n");
        let refusal =
            "it re-declares `class AirQuality`, which `include/air_quality.hpp` already declares";

        // before: the unit's own structure · after: the answer re-declared it · after the rollback: the
        // restored bytes are the unit's again.
        let backend = Fake::new(vec![errs(&[]), errs(&[]), errs(&[])])
            .planning(vec![(
                name.clone(),
                "class AirQuality final {};\n".to_string(),
            )])
            .hosting(vec![Some(true), Some(true), Some(true)])
            .targeting(vec![None, None, None])
            .declaring(vec![None, Some(refusal.to_string()), None]);
        let report =
            run_code_modify(&backend, "implement it", &[tmp.path().to_path_buf()], 3).await;

        assert!(
            !report.success,
            "a green build is not the question: {report:?}"
        );
        assert_eq!(report.files_reverted, vec![name]);
        assert!(report.files_changed.is_empty(), "{report:?}");
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "int original;\n",
            "the answer that was not the unit is rolled back"
        );
        assert!(
            report.caveats.iter().any(|c| c.contains(refusal)),
            "the refusal sentence reaches the report: {:?}",
            report.caveats
        );
        assert!(
            report.summary().contains(refusal),
            "and the user's summary: {}",
            report.summary()
        );
    }

    /// A rollback restores the files, so a measurement taken after it describes the *restored*
    /// tree — clean, and clueless about why the round failed. The report must speak from the round
    /// that was judged, or a rejected edit reads as "the project got worse" with nothing to show
    /// for it: no count, and no compiler message.
    #[tokio::test]
    async fn reports_the_errors_of_the_round_it_rolled_back() {
        let (tmp, _file, name) = project("int original;\n");

        // before: clean · the round's after: 2 errors · the post-revert re-measure: clean again.
        let backend = Fake::new(vec![errs(&[]), errs(&[("a.cpp", 2)]), errs(&[])])
            .planning(vec![(name.clone(), "int broken( ;\n".to_string())])
            .hosting(vec![Some(true), Some(true), Some(true)])
            .targeting(vec![None, None, None]);
        let report = run_code_modify(&backend, "break it", &[tmp.path().to_path_buf()], 3).await;

        assert!(!report.success);
        assert_eq!(report.files_reverted, vec![name]);
        assert_eq!(
            report.build_errors_after, 2,
            "the count must describe the round that was rolled back, not the restored tree: {report:?}"
        );
        assert!(
            report
                .build_error_detail
                .values()
                .flatten()
                .any(|e| e.message.contains("boom")),
            "the compiler's own message must survive the revert: {report:?}"
        );
        let summary = report.summary();
        assert!(
            summary.contains("compile errors:") && summary.contains("boom"),
            "a rolled-back edit must say why: {summary}"
        );
    }

    /// Host tests are a gate: a change that breaks them is rolled back even though it
    /// still compiles.
    #[tokio::test]
    async fn rolls_back_a_change_that_breaks_the_host_tests() {
        let (tmp, file, name) = project("int original;\n");

        let backend = Fake::new(vec![errs(&[]), errs(&[])])
            .planning(vec![(name.clone(), "int changed;\n".to_string())])
            .hosting(vec![Some(true), Some(false)])
            .targeting(vec![None, None]);
        let report =
            run_code_modify(&backend, "break the tests", &[tmp.path().to_path_buf()], 3).await;

        assert!(!report.success);
        assert_eq!(report.files_reverted, vec![name]);
        assert_eq!(report.host_tests_passed_before, Some(true));
        assert_eq!(report.host_tests_passed_after, Some(false));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "int original;\n");
    }

    /// With a board connected the target tests run, and the report says so — no caveat.
    #[tokio::test]
    async fn verifies_against_the_board_when_one_is_connected() {
        let (tmp, file, name) = project("int original;\n");

        let backend = Fake::new(vec![errs(&[]), errs(&[])])
            .planning(vec![(name.clone(), "int changed;\n".to_string())])
            .hosting(vec![Some(true), Some(true)])
            .targeting(vec![Some(true), Some(true)]);
        let report = run_code_modify(&backend, "change it", &[tmp.path().to_path_buf()], 3).await;

        assert!(report.success, "{report:?}");
        assert_eq!(report.verified, Verified::WithTarget);
        assert_eq!(report.target_tests_passed_after, Some(true));
        assert!(
            !report
                .caveats
                .iter()
                .any(|c| c.contains("no board connected")),
            "a board ran the tests, so there is nothing to caveat: {:?}",
            report.caveats
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "int changed;\n");
    }

    /// Target tests are a gate too when they ran: passing on the host is not enough if
    /// the board now fails.
    #[tokio::test]
    async fn rolls_back_when_the_target_tests_regress() {
        let (tmp, file, name) = project("int original;\n");

        let backend = Fake::new(vec![errs(&[]), errs(&[])])
            .planning(vec![(name.clone(), "int changed;\n".to_string())])
            .hosting(vec![Some(true), Some(true)])
            .targeting(vec![Some(true), Some(false)]);
        let report = run_code_modify(
            &backend,
            "break it on the board",
            &[tmp.path().to_path_buf()],
            3,
        )
        .await;

        assert!(!report.success);
        assert_eq!(report.files_reverted, vec![name]);
        assert_eq!(report.target_tests_passed_after, Some(false));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "int original;\n");
    }

    /// Nothing proposed is a failure the user sees, and nothing is written — not a
    /// silent success.
    #[tokio::test]
    async fn writes_nothing_when_the_model_proposes_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let backend = Fake::new(vec![errs(&[])]);
        let report =
            run_code_modify(&backend, "do something", &[tmp.path().to_path_buf()], 3).await;

        assert!(!report.success);
        assert!(report.error.is_some(), "{report:?}");
        assert_eq!(report.rounds, 0);
        assert_eq!(backend.build_calls(), 0, "no plan means no build");
    }

    /// A run builds twice — once to learn the baseline, once to judge the change — and
    /// not a third time, because nothing changed in between. That cadence is what keeps
    /// a free-text change affordable.
    #[tokio::test]
    async fn measures_once_for_the_baseline_and_once_for_the_verdict() {
        let (tmp, _file, name) = project("int original;\n");

        let backend = Fake::new(vec![errs(&[]), errs(&[])])
            .planning(vec![(name, "int changed;\n".to_string())])
            .hosting(vec![Some(true), Some(true)])
            .targeting(vec![None, None]);
        let report = run_code_modify(&backend, "change it", &[tmp.path().to_path_buf()], 3).await;

        assert!(report.success, "{report:?}");
        assert_eq!(report.rounds, 1);
        assert_eq!(
            backend.build_calls(),
            2,
            "the verdict measurement is reused for the final state"
        );
    }

    /// The first file of a plan has nothing to agree with, so its prompt is the request
    /// unchanged — carry-forward must not alter the first rewrite.
    #[test]
    fn first_file_has_nothing_to_agree_with() {
        assert_eq!(plan_context("add a timeout", &[]), "add a timeout");
    }

    /// A later file is shown the rewrites already planned, so it is written against the
    /// same declarations as the file that came before it — the drift that rolled the
    /// whole plan back with a compile error in the file that came second.
    #[test]
    fn later_files_are_shown_the_rewrites_already_planned() {
        let planned = vec![
            PlannedChange {
                file: "include/rolling_average.hpp".to_string(),
                content: "bool value(float* out) const;".to_string(),
            },
            PlannedChange {
                file: "src/rolling_average.cpp".to_string(),
                content: "bool value(float* out) const { return false; }".to_string(),
            },
        ];

        let context = plan_context("make it a rolling average", &planned);

        assert!(
            context.starts_with("make it a rolling average"),
            "{context}"
        );
        assert!(
            context.contains("Already planned as part of THIS same change"),
            "{context}"
        );
        // Each earlier rewrite is present, path first, and in plan order — the header
        // before the source — so the contract the rest follow is unambiguous.
        let header = context.find("include/rolling_average.hpp").unwrap();
        let source = context.find("src/rolling_average.cpp").unwrap();
        assert!(header < source, "{context}");
        assert!(
            context.contains("bool value(float* out) const;"),
            "{context}"
        );
        assert!(
            context.contains("bool value(float* out) const { return false; }"),
            "{context}"
        );
    }

    /// A rewrite that came back byte-identical is not a write — but it is still the contract the
    /// files after it are written against. The header of a component edit is rewritten first, and an
    /// edit whose header is already right is the ordinary case: dropping it from the context left the
    /// source of exactly that edit with no distinct statement of the header in its prompt.
    #[test]
    fn an_unchanged_rewrite_is_not_written_but_is_still_the_contract() {
        let header = "bool value(float* out) const;";
        let mut draft = PlanDraft::new();

        // The header comes back exactly as it already is on disk.
        assert!(!draft.record("include/rolling_average.hpp", header, header));
        // The source is a real change.
        let source = "bool value(float* out) const { return false; }";
        assert!(draft.record("src/rolling_average.cpp", "old body", source));

        // Only the source is handed to the spine...
        let written = draft.into_changes();
        assert_eq!(written.len(), 1, "{written:?}");
        assert_eq!(written[0].file, "src/rolling_average.cpp");

        // ...but the context the source was written against carried the header anyway.
        let mut draft = PlanDraft::new();
        draft.record("include/rolling_average.hpp", header, header);
        let context = draft.context("make it a rolling average");
        assert!(
            context.contains("Already planned as part of THIS same change"),
            "{context}"
        );
        assert!(context.contains("include/rolling_average.hpp"), "{context}");
        assert!(context.contains(header), "{context}");

        // And in the prompt the source is actually rewritten from, the contract comes *before* the
        // body it governs — not after it, where it reads as commentary on the answer.
        let prompt = crate::build::generic_helpers::modify_code_prompt(
            "src/rolling_average.cpp",
            "bool value(float* out) const { return true; }",
            &context,
        );
        let declared = prompt.find(header).unwrap();
        let body = prompt.find("Current content:").unwrap();
        assert!(declared < body, "{prompt}");
    }

    /// A plan whose every rewrite matched what is on disk writes nothing and is not empty-handed:
    /// the two mean opposite things to the caller — "already up to date" versus "nothing usable".
    #[test]
    fn a_draft_of_unchanged_rewrites_writes_nothing_but_recorded_them() {
        let mut draft = PlanDraft::new();
        assert!(draft.is_empty());
        assert!(!draft.recorded_any());

        assert!(!draft.record("include/a.hpp", "int x_;", "int x_;"));
        assert!(draft.is_empty(), "an unchanged rewrite is not a write");
        assert!(draft.recorded_any(), "but the model did answer");
        assert!(draft.into_changes().is_empty());
    }

    /// A plan whose rewrites all match the files already on disk is a no-op, not the failure that
    /// "the model proposed nothing" is: the request is already in effect. A re-run against finished
    /// files must say so, and — since the disk did not change — must not pay for a build to say it.
    #[tokio::test]
    async fn an_empty_plan_that_matched_everything_is_reported_as_up_to_date() {
        let (tmp, file, _name) = project("int done;\n");

        let backend = Fake::new(vec![]).planning(vec![]);
        let report = run_code_modify(&backend, "do it", &[tmp.path().to_path_buf()], 1).await;

        assert!(report.up_to_date, "{report:?}");
        assert!(report.success, "{report:?}");
        assert!(report.error.is_none(), "{report:?}");
        assert!(report.files_changed.is_empty());
        assert_eq!(
            backend.build_calls(),
            0,
            "nothing was written, so there is nothing to verify"
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "int done;\n");
        assert!(
            report.summary().contains("already up to date"),
            "{}",
            report.summary()
        );
    }

    /// `None` stays a failure: the model proposed nothing usable at all, which is not the same as
    /// proposing that the files are already correct.
    #[tokio::test]
    async fn a_plan_that_proposed_nothing_is_still_a_failure() {
        let (tmp, _file, _name) = project("int original;\n");

        let backend = Fake::new(vec![]);
        let report = run_code_modify(&backend, "do it", &[tmp.path().to_path_buf()], 1).await;

        assert!(!report.success, "{report:?}");
        assert!(!report.up_to_date, "{report:?}");
        assert!(
            report
                .error
                .as_deref()
                .is_some_and(|e| e.contains("proposed no changes")),
            "{report:?}"
        );
    }

    /// An unreachable model is not a model that proposed nothing. The two failures have different
    /// causes and different fixes, and a transport error written up as the model's own refusal is
    /// what made an outage at the endpoint look like the model choosing to do nothing.
    #[tokio::test]
    async fn an_unreachable_model_is_not_reported_as_proposing_nothing() {
        let (tmp, file, _name) = project("int original;\n");

        let backend = Fake::new(vec![]).unreachable(
            "LLM request failed: error sending request for url \
             (http://10.0.10.131:8000/v1/chat/completions)",
        );
        let report = run_code_modify(&backend, "do it", &[tmp.path().to_path_buf()], 1).await;

        assert!(!report.success, "{report:?}");
        assert!(!report.up_to_date, "{report:?}");
        let error = report.error.as_deref().unwrap_or_default();
        assert!(
            error.contains("could not be reached") && error.contains("error sending request"),
            "{report:?}"
        );
        assert!(!error.contains("proposed no changes"), "{report:?}");
        assert_eq!(
            backend.build_calls(),
            0,
            "nothing was written, so there is nothing to verify"
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "int original;\n");
    }

    /// The one decision the component edit makes differently: it rewrites its whole scope, because
    /// the header, source and test are one contract and a subset of them cannot agree with itself.
    /// A free-text change keeps the model's choice, still filtered to the scope as a guardrail.
    #[test]
    fn a_component_edit_rewrites_the_whole_scope() {
        let scope = vec![
            PathBuf::from("/c/include/a.hpp"),
            PathBuf::from("/c/src/a.cpp"),
            PathBuf::from("/c/test/a_test.cpp"),
        ];
        let reply = "- /c/include/a.hpp\n";

        assert_eq!(
            files_to_rewrite(&scope, reply, true),
            scope,
            "every file in a component's scope is rewritten"
        );
        assert_eq!(
            files_to_rewrite(&scope, reply, false),
            vec![PathBuf::from("/c/include/a.hpp")],
            "a free-text change keeps the model's choice"
        );
        assert!(
            files_to_rewrite(&scope, "/etc/passwd\n", false).is_empty(),
            "the scope still bounds a free-text choice"
        );
    }

    /// A backend that answers a **different** plan on each attempt and keeps the last failure it
    /// reported, the way the coordinator does: `build` writes that failure and `begin_attempt` clears
    /// it.
    ///
    /// The real backend keeps the compiler's and `ctest`'s output across a rollback — that is what
    /// the retry reads — so the fake keeps it the same way, or the test would prove the loop against a
    /// record the loop could never see.
    struct Retrying {
        plans: Mutex<Vec<Result<Option<Vec<PlannedChange>>, String>>>,
        prompts: Mutex<Vec<String>>,
        builds: Mutex<Vec<ErrorsByFile>>,
        last_failure: Mutex<Option<String>>,
        attempts: Mutex<usize>,
    }

    impl Retrying {
        fn new(
            plans: Vec<Result<Option<Vec<PlannedChange>>, String>>,
            builds: Vec<ErrorsByFile>,
        ) -> Self {
            Self {
                plans: Mutex::new(plans),
                prompts: Mutex::new(Vec::new()),
                builds: Mutex::new(builds),
                last_failure: Mutex::new(None),
                attempts: Mutex::new(0),
            }
        }

        fn prompts(&self) -> Vec<String> {
            self.prompts.lock().unwrap().clone()
        }

        fn attempts(&self) -> usize {
            *self.attempts.lock().unwrap()
        }
    }

    #[async_trait::async_trait]
    impl CodeModifyBackend for Retrying {
        async fn plan(
            &self,
            prompt: &str,
            _scope: &[PathBuf],
        ) -> Result<Option<Vec<PlannedChange>>, String> {
            self.prompts.lock().unwrap().push(prompt.to_string());
            let mut plans = self.plans.lock().unwrap();
            if plans.is_empty() {
                return Ok(None);
            }
            plans.remove(0)
        }

        async fn build(&self) -> ErrorsByFile {
            let errors = step(&self.builds);
            // Only a failure writes, exactly as the coordinator does — so the clean re-measure taken
            // after a rollback leaves the rejected round's words in place for the retry to read.
            if let Some(first) = errors.values().flatten().next() {
                *self.last_failure.lock().unwrap() = Some(first.message.clone());
            }
            errors
        }

        async fn host_tests(&self) -> Option<bool> {
            Some(true)
        }

        async fn target_tests(&self) -> Option<bool> {
            None
        }

        fn begin_attempt(&self) {
            *self.attempts.lock().unwrap() += 1;
            *self.last_failure.lock().unwrap() = None;
        }
    }

    /// The whole point: an attempt the gate rejects is **re-asked with the compiler's own words**, and
    /// the second attempt lands. Without this, the layout the model cannot reason about (a padded
    /// struct) fails every run the same way, because nothing tells it what went wrong.
    #[tokio::test]
    async fn a_rejected_attempt_is_re_asked_with_the_compilers_words() {
        let (tmp, file, name) = project("int original;\n");
        let broken = "static_assert(sizeof(Sample) == 48);\n";
        let fixed = "int fixed() { return 0; }\n";
        let backend = Retrying::new(
            vec![
                Ok(Some(vec![PlannedChange {
                    file: name.clone(),
                    content: broken.to_string(),
                }])),
                Ok(Some(vec![PlannedChange {
                    file: name.clone(),
                    content: fixed.to_string(),
                }])),
            ],
            // attempt 1: before clean, after broken; the clean re-measure after the rollback repeats
            // the last scripted answer. attempt 2 starts clean and stays clean.
            vec![errs(&[]), errs(&[("a.cpp", 1)]), errs(&[])],
        );

        let report = run_code_modify_with_retry(
            &backend,
            "write the record",
            &[tmp.path().to_path_buf()],
            3,
            || backend.last_failure.lock().unwrap().clone(),
        )
        .await;

        assert!(report.success, "{report:?}");
        assert_eq!(report.files_changed, vec![name.clone()]);
        assert!(report.files_reverted.is_empty(), "{report:?}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), fixed);

        let prompts = backend.prompts();
        assert_eq!(prompts.len(), 2, "the model is asked twice: {prompts:?}");
        assert_eq!(
            prompts[0], "write the record",
            "the first ask is the request itself"
        );
        assert!(
            prompts[1].contains("write the record")
                && prompts[1].contains("## The previous attempt was rejected"),
            "the retry carries the request and says it is a retry: {}",
            prompts[1]
        );
        assert!(
            prompts[1].contains("a.cpp:0:1: error: boom"),
            "the compiler's own words reach the model: {}",
            prompts[1]
        );
        assert_eq!(
            backend.attempts(),
            2,
            "begin_attempt runs before each attempt, so a failure names its own attempt"
        );
    }

    /// A change that lands on the first attempt is never re-asked: the retry is for a rejection, not a
    /// habit that spends a second model call on every edit.
    #[tokio::test]
    async fn a_change_that_lands_first_time_is_never_re_asked() {
        let (tmp, file, name) = project("int original;\n");
        let backend = Retrying::new(
            vec![Ok(Some(vec![PlannedChange {
                file: name.clone(),
                content: "int fixed() { return 0; }\n".to_string(),
            }]))],
            vec![errs(&[])],
        );

        let report =
            run_code_modify_with_retry(&backend, "fix it", &[tmp.path().to_path_buf()], 3, || {
                backend.last_failure.lock().unwrap().clone()
            })
            .await;

        assert!(report.success, "{report:?}");
        assert_eq!(backend.prompts().len(), 1, "one ask is enough");
        assert_eq!(
            backend.attempts(),
            1,
            "begin_attempt runs once, before the only attempt"
        );
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "int fixed() { return 0; }\n"
        );
    }

    /// A model that could not be **asked** is not re-asked: the endpoint is what failed, and another
    /// prompt spends the same failure again. `run_code_modify` already tells the two apart, and the
    /// retry must not blur them back together.
    #[tokio::test]
    async fn an_unreachable_model_is_not_re_asked() {
        let (tmp, _file, _name) = project("int original;\n");
        let backend = Retrying::new(
            vec![Err("error sending request".to_string())],
            vec![errs(&[])],
        );

        let report =
            run_code_modify_with_retry(&backend, "fix it", &[tmp.path().to_path_buf()], 3, || {
                backend.last_failure.lock().unwrap().clone()
            })
            .await;

        assert!(!report.success, "{report:?}");
        assert!(
            report
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("could not be reached"),
            "{report:?}"
        );
        assert_eq!(
            backend.prompts().len(),
            1,
            "a transport error is not fixed by asking again"
        );
    }

    /// A run that cannot converge stops at the ceiling and still hands back the last attempt's
    /// compiler output — a ceiling, not a silent give-up. The caller has the sentence that says what
    /// is wrong even when the model could not act on it.
    #[tokio::test]
    async fn a_run_that_cannot_converge_reports_the_last_attempts_output() {
        let (tmp, file, name) = project("int original;\n");
        let broken = || -> Result<Option<Vec<PlannedChange>>, String> {
            Ok(Some(vec![PlannedChange {
                file: name.clone(),
                content: "static_assert(sizeof(Sample) == 48);\n".to_string(),
            }]))
        };
        let backend = Retrying::new(
            vec![broken(), broken(), broken()],
            // Each attempt measures before, after and once more after its rollback: clean, broken,
            // clean — twice over.
            vec![
                errs(&[]),
                errs(&[("a.cpp", 1)]),
                errs(&[]),
                errs(&[]),
                errs(&[("a.cpp", 1)]),
                errs(&[]),
            ],
        );

        let report = run_code_modify_with_retry(
            &backend,
            "write the record",
            &[tmp.path().to_path_buf()],
            2,
            || backend.last_failure.lock().unwrap().clone(),
        )
        .await;

        assert!(!report.success, "{report:?}");
        assert_eq!(
            backend.prompts().len(),
            2,
            "the ceiling bounds the asks: {:?}",
            backend.prompts()
        );
        assert_eq!(report.files_reverted, vec![name]);
        assert_eq!(
            report.build_errors_after, 1,
            "the last attempt's count is what is reported: {report:?}"
        );
        assert_eq!(
            report
                .build_error_detail
                .values()
                .flatten()
                .next()
                .map(|d| d.message.as_str()),
            Some("a.cpp:0:1: error: boom"),
            "and the message behind it: {report:?}"
        );
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "int original;\n",
            "the rejected code is rolled back"
        );
    }
}
