// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! Where a board or chip **capture** has got to — the flow the capture sheet draws as a stepper.
//!
//! A capture is one long request: research, validate a chip, write it, validate the board, write
//! it, read the resolved profile back (a chip capture stops after its write). While it runs the
//! transcript is silent, and the coordinator's activity line only says *which tools* a round is
//! about to call — never which stage the flow is in, whether that stage succeeded, or what a
//! refusal says. This module is the answer to that: a derived **snapshot** of the whole flow, one
//! stage per step, each with its state and the evidence the tool result carried.
//!
//! Three rules, the same three the rest of the coordinator's flow state follows:
//!
//!  * **evidence, not prose.** Every stage state comes from a tool result — `platform/validate`'s
//!    `ok`/`refusals`/`missing`/`unconfirmed`, `platform/write`'s `written`, `platforms/reload`'s
//!    `profile`/`profile_error`. A model that says it wrote a board has not written one;
//!    `wrote_board_this_turn` and this module read the same facts, so the stepper cannot claim
//!    more than the loop did.
//!  * **the snapshot is the whole flow.** One snapshot per round rather than deltas: a flow is at
//!    most six stages and a capture is bounded, so a full snapshot means the reader never merges
//!    state and a snapshot is always a complete answer to "where are we?".
//!  * **a refusal is a stage, not a verdict on the flow.** A refused validation leaves that stage
//!    `Failed` with the refusals attached and the rest `Pending`, which is what a retry is: the
//!    next round marks the same stage `Active` again and, when it passes, `Done`.
//!
//! What the flow *is* (which stages exist, in what order) is [`CaptureStage::for_flow`]. What it
//! has *done* is [`capture_snapshot`] (after a round's results) and [`capture_active`] (before a
//! round's calls, so the wait reads as work).

use serde_json::{json, Value};

/// The activity line for a flow that stopped to ask a question.
///
/// One sentence, in one place, because the coordinator emits it and the sheet draws the same state:
/// a flow at rest has not failed, and a spinner over a question the person has not answered is the
/// stall this line exists to replace.
pub const WAITING_LINE: &str = "… waiting for your answer";

/// Which authoring flow a snapshot belongs to.
///
/// The two flows share a stem (`research`, the chip half) and differ in what ends them: a chip
/// capture is finished by a chip write, a board capture by a board write. That difference is the
/// whole reason a chip write cannot end a board capture, and it is spelled out here once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureFlow {
    Board,
    Chip,
}

impl CaptureFlow {
    /// The word the event and the guidance both use.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Board => "board",
            Self::Chip => "chip",
        }
    }

    /// The stage whose completion is the flow's artifact.
    pub fn terminal(self) -> CaptureStage {
        match self {
            Self::Board => CaptureStage::BoardWrite,
            Self::Chip => CaptureStage::ChipWrite,
        }
    }
}

/// One stage of a capture, in the order the flow runs it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureStage {
    /// Vendor docs, the board's wiki, a schematic, the registry: the facts the YAML will state.
    Research,
    /// `platform/validate` on a chip document — the schema, the core field set and the vocabulary.
    ChipValidate,
    /// `platform/write` of that chip: the entry that lands in the graph.
    ChipWrite,
    /// `platform/validate` on a board document.
    BoardValidate,
    /// `platform/write` of that board — the artifact a board capture exists to produce.
    BoardWrite,
    /// `platforms/reload { board }` and the resolved `profile` it answers: proof the catalogue can
    /// actually resolve what was just written.
    Profile,
}

impl CaptureStage {
    /// The key the JSON payload and the UI both use.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Research => "research",
            Self::ChipValidate => "chip_validate",
            Self::ChipWrite => "chip_write",
            Self::BoardValidate => "board_validate",
            Self::BoardWrite => "board_write",
            Self::Profile => "profile",
        }
    }

    /// The stage's name in a sentence — the activity line's words.
    pub fn label(self) -> &'static str {
        match self {
            Self::Research => "Research",
            Self::ChipValidate => "Chip validation",
            Self::ChipWrite => "Chip write",
            Self::BoardValidate => "Board validation",
            Self::BoardWrite => "Board write",
            Self::Profile => "Profile read-back",
        }
    }

    /// The stages a flow runs, in order.
    ///
    /// A chip capture has no board half and no read-back: it ends at the chip write, so no
    /// `platforms/reload` is needed (nothing resolves a chip alone). A board capture runs the chip
    /// half **optionally** — the silicon may already be in the catalogue — which the fold resolves
    /// by marking those two stages `Skipped` once the board half has begun.
    pub fn for_flow(flow: CaptureFlow) -> &'static [CaptureStage] {
        match flow {
            CaptureFlow::Board => &[
                Self::Research,
                Self::ChipValidate,
                Self::ChipWrite,
                Self::BoardValidate,
                Self::BoardWrite,
                Self::Profile,
            ],
            CaptureFlow::Chip => &[Self::Research, Self::ChipValidate, Self::ChipWrite],
        }
    }
}

/// What a stage is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StageState {
    /// Not reached yet.
    Pending,
    /// A round of tool calls that this stage owns is about to run.
    Active,
    /// The tool that owns the stage reported success.
    Done,
    /// The tool that owns the stage refused, and the evidence says why.
    Failed,
    /// Not part of this capture: a board whose silicon is already in the catalogue.
    Skipped,
}

impl StageState {
    /// The key the JSON payload and the UI both use.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Active => "active",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
        }
    }
}

/// What a tool result said about a stage, carried **verbatim**.
///
/// The fields are `platform/validate`'s own diagnostic (see `validate_text` in
/// [`crate::actors::platform_tools`]) plus `error`, which `platform/write` and `platforms/reload`
/// use for their refusals. Re-formatting any of them into prose here would put a second reading of
/// a refusal in front of the person; the one the model was handed is the one to draw.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CaptureEvidence {
    /// Documents the catalogue would not accept — the schema's own rules plus the vocabulary.
    pub refusals: Vec<String>,
    /// Chip core fields the document left out, named (`architecture.target_triple`).
    pub missing: Vec<String>,
    /// Facts whose origin is stated and still to be confirmed. **Reported, never a failure.**
    pub unconfirmed: Vec<String>,
    /// The document does not deserialise into a [`crate::platform::Platform`].
    pub schema_error: Option<String>,
    /// The document is not YAML.
    pub parse_error: Option<String>,
    /// A write or a reload refused for a reason outside the document (`already exists`, a profile
    /// that does not resolve).
    pub error: Option<String>,
}

impl CaptureEvidence {
    /// True when there is nothing to say: no refusal, no gap, no warning, no error.
    pub fn is_empty(&self) -> bool {
        self.refusals.is_empty()
            && self.missing.is_empty()
            && self.unconfirmed.is_empty()
            && self.schema_error.is_none()
            && self.parse_error.is_none()
            && self.error.is_none()
    }

    /// The one sentence a failed stage shows: the refusal the model was handed, first.
    fn summary(&self) -> Option<String> {
        self.error
            .clone()
            .or_else(|| self.refusals.first().cloned())
            .or_else(|| self.missing.first().cloned())
            .or_else(|| self.parse_error.clone())
            .or_else(|| self.schema_error.clone())
    }

    /// The payload the UI decodes. `null` for a field that said nothing, so a missing reason and an
    /// empty list never read alike.
    fn to_json(&self) -> Value {
        json!({
            "refusals": self.refusals,
            "missing": self.missing,
            "unconfirmed": self.unconfirmed,
            "schema_error": self.schema_error,
            "parse_error": self.parse_error,
            "error": self.error,
        })
    }
}

/// One stage, as a round left it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureStep {
    pub stage: CaptureStage,
    pub state: StageState,
    /// The one line a reader sees: the refusal for a failed stage, or what is left to confirm for
    /// a passing one that carried unconfirmed facts.
    pub detail: Option<String>,
    /// The tool's own words, when the stage has anything to say.
    pub evidence: Option<CaptureEvidence>,
}

/// How the flow ended, once it has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptureOutcome {
    /// The artifact landed, named by the id its own write reported.
    Captured(String),
    /// The flow stopped at a refusal. The stage is the answer to "where did it fail?".
    Failed(CaptureStage),
}

/// The whole flow, after a round.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureSnapshot {
    pub flow: CaptureFlow,
    /// One entry per stage of [`CaptureStage::for_flow`], in that order.
    pub stages: Vec<CaptureStep>,
    /// The entry id the flow is about, when a result named it. Carried so a snapshot emitted
    /// *before* a round still knows what the previous one captured.
    pub id: Option<String>,
    /// The flow's artifact landed.
    pub complete: bool,
    /// The verdict: `Captured` on completion, `Failed` on a refusal, `None` while it runs.
    pub outcome: Option<CaptureOutcome>,
    /// The flow is **at rest** because the model asked a question instead of calling a tool
    /// ("which board?", "is this the right chip?").
    ///
    /// Neither a failure nor a completion: the next turn continues from the stages this one
    /// settled. A flag rather than a stage, because no tool produced one — a stage named after a
    /// sentence would be the one thing this module refuses to do, which is put a tool's authority
    /// on a model's prose.
    pub waiting: bool,
}

impl CaptureSnapshot {
    /// The flow at its start: every stage of the flow `Pending`, nothing known yet.
    pub fn pending(flow: CaptureFlow) -> Self {
        rebuild(flow, pending_stages(flow), None)
    }

    /// The flow at rest, with the model having spoken rather than called a tool.
    ///
    /// The stages are left exactly as the last round left them: a question is about *something*,
    /// and nothing in the tool results says what. Only the fact that the flow is waiting is stated.
    /// The next round clears it, because every snapshot built by [`capture_active`] or
    /// [`capture_snapshot`] is a fresh one.
    pub fn waiting(self) -> Self {
        Self {
            waiting: true,
            ..self
        }
    }

    /// The payload the capture sheet decodes — the `capture` field of an activity record.
    pub fn to_json(&self) -> Value {
        let stages: Vec<Value> = self
            .stages
            .iter()
            .map(|step| {
                let mut out = json!({
                    "stage": step.stage.as_str(),
                    "state": step.state.as_str(),
                });
                if let Some(detail) = &step.detail {
                    out["detail"] = json!(detail);
                }
                if let Some(evidence) = &step.evidence {
                    out["evidence"] = evidence.to_json();
                }
                out
            })
            .collect();
        json!({
            "flow": self.flow.as_str(),
            "stages": stages,
            "complete": self.complete,
            "waiting": self.waiting,
            "outcome": match &self.outcome {
                Some(CaptureOutcome::Captured(id)) => json!({ "kind": "captured", "id": id }),
                Some(CaptureOutcome::Failed(stage)) => {
                    json!({ "kind": "failed", "stage": stage.as_str() })
                }
                None => Value::Null,
            },
        })
    }

    /// The level the activity line carries: `error` for a refusal, `finished` for the verdict,
    /// `info` while the flow runs — the same three the right pane's log already colours.
    pub fn level(&self) -> &'static str {
        if matches!(self.outcome, Some(CaptureOutcome::Failed(_))) {
            "error"
        } else if self.complete {
            "finished"
        } else {
            "info"
        }
    }
}

impl CaptureSnapshot {
    /// The one line the activity log shows for this snapshot, read **against the one before it**.
    ///
    /// The verdict when there is one (the captured entry, or the stage and the refusal that stopped
    /// the flow), otherwise the stage that just moved. Written from the snapshot rather than from
    /// the round's tool names so the line and the stepper cannot tell two different stories.
    pub fn summary_after(&self, before: Option<&CaptureSnapshot>) -> String {
        match &self.outcome {
            Some(CaptureOutcome::Captured(id)) if !id.is_empty() => {
                format!("✓ captured `{id}`")
            }
            Some(CaptureOutcome::Captured(_)) => "✓ captured".to_string(),
            Some(CaptureOutcome::Failed(stage)) => {
                let step = self.stages.iter().find(|step| step.stage == *stage);
                match step.and_then(|step| step.detail.clone()) {
                    Some(detail) => format!("✗ {}: {detail}", stage.label()),
                    None => format!("✗ {}", stage.label()),
                }
            }
            None => {
                // The last stage whose state moved off what the previous snapshot said. `rev` so a
                // round that batched research and a validation reports the validation.
                let moved = self.stages.iter().rev().find(|step| {
                    match before.and_then(|snapshot| {
                        snapshot
                            .stages
                            .iter()
                            .find(|prior| prior.stage == step.stage)
                    }) {
                        Some(prior) => prior.state != step.state,
                        // With no snapshot to read against, only a stage something happened to
                        // counts: `Pending` and `Skipped` are what an untouched stage looks like.
                        None => !matches!(step.state, StageState::Pending | StageState::Skipped),
                    }
                });
                let Some(step) = moved else {
                    return "…".to_string();
                };
                match step.state {
                    StageState::Failed => match step.detail.clone() {
                        Some(detail) => format!("✗ {}: {detail}", step.stage.label()),
                        None => format!("✗ {}", step.stage.label()),
                    },
                    StageState::Done => {
                        let unconfirmed = step
                            .evidence
                            .as_ref()
                            .map(|evidence| evidence.unconfirmed.len())
                            .unwrap_or(0);
                        if unconfirmed > 0 {
                            format!(
                                "✓ {} · {unconfirmed} fact(s) to confirm",
                                step.stage.label()
                            )
                        } else {
                            format!("✓ {}", step.stage.label())
                        }
                    }
                    _ => format!("… {}", step.stage.label()),
                }
            }
        }
    }
}

/// Fold one round's **tool results** into the flow.
///
/// This is the only transition the capture flow makes on a round, and it reads the results the
/// same way `wrote_board_this_turn` and `wrote_chip_this_turn` do — from `/result/written` and
/// `/result/validation/kind` — so the stepper and the loop's completion check cannot disagree.
///
/// A tool that answers about nothing this flow owns changes nothing: a failed shell command, a
/// research call (which marks `Research` `Done` and stops there), a `platform/write` whose `kind`
/// never reached the door. Staying put is honest — the next round is a retry, and a flow that
/// guessed would name a stage the model never reached.
pub fn capture_snapshot(
    flow: CaptureFlow,
    previous: Option<&CaptureSnapshot>,
    tool_results: &[Value],
) -> CaptureSnapshot {
    let carried = previous.filter(|snapshot| snapshot.flow == flow);
    let mut stages = carried
        .map(|snapshot| snapshot.stages.clone())
        .unwrap_or_else(|| pending_stages(flow));
    let mut id = carried.and_then(|snapshot| snapshot.id.clone());

    for result in tool_results {
        let tool = result
            .get("tool_name")
            .and_then(Value::as_str)
            .unwrap_or("");
        if is_research_tool(tool) {
            settle(&mut stages, CaptureStage::Research, StageState::Done, None);
            continue;
        }
        // `{ tool_name, error }` is the dispatcher's own failure (a missing argument, an unknown
        // tool): it names no stage and no document, so it changes nothing here.
        let Some(body) = result.get("result") else {
            continue;
        };
        match tool {
            "platform/validate" => {
                let stage = validate_stage(body.get("kind").and_then(Value::as_str), flow);
                let ok = body.get("ok").and_then(Value::as_bool) == Some(true);
                let evidence = evidence_from(body);
                apply_validated(&mut stages, stage, ok, evidence);
            }
            "platform/write" => {
                let validation = body.get("validation");
                let kind = validation
                    .and_then(|validation| validation.get("kind"))
                    .and_then(Value::as_str);
                let stage = write_stage(kind, flow);
                let written = body.get("written").and_then(Value::as_bool) == Some(true);
                let evidence = write_evidence(body);
                apply_validated(&mut stages, stage, written, evidence);
                // The id the entry carries, from the diagnostic that validated it — a write
                // refuses a document without one, so a landed write always names it.
                if written && stage == flow.terminal() {
                    if let Some(declared) = validation
                        .and_then(|validation| validation.get("id"))
                        .and_then(Value::as_str)
                    {
                        id = Some(declared.to_string());
                    }
                }
            }
            "platforms/reload" => {
                let refused = body
                    .get("profile_error")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|error| !error.is_empty());
                if let Some(error) = refused {
                    let evidence = CaptureEvidence {
                        error: Some(error.to_string()),
                        ..CaptureEvidence::default()
                    };
                    apply_validated(&mut stages, CaptureStage::Profile, false, evidence);
                } else if body
                    .get("profile")
                    .is_some_and(|profile| !profile.is_null())
                {
                    // A reload with no `board` answers `{ ok, count }` alone — the catalogue was
                    // re-read, but no profile was resolved, and this stage is the *profile*.
                    apply_validated(
                        &mut stages,
                        CaptureStage::Profile,
                        true,
                        CaptureEvidence::default(),
                    );
                }
            }
            _ => {}
        }
    }

    rebuild(flow, stages, id)
}

/// Mark the stages a round is **about to** work on as `Active`.
///
/// Emitted before the calls run, for the same reason the coordinator's "Step N: …" line is: the
/// wait itself should read as work rather than as a stall. The stage comes from the tool name and
/// its `kind` argument, because the results that would say it do not exist yet.
///
/// A stage that is already `Done` stays `Done` — a second write to the same entry is not the flow
/// going backwards — while a `Failed` one goes back to `Active`, which is what a retry is.
pub fn capture_active(
    flow: CaptureFlow,
    previous: Option<&CaptureSnapshot>,
    tool_calls: &[Value],
) -> CaptureSnapshot {
    let carried = previous.filter(|snapshot| snapshot.flow == flow);
    let mut stages = carried
        .map(|snapshot| snapshot.stages.clone())
        .unwrap_or_else(|| pending_stages(flow));
    let id = carried.and_then(|snapshot| snapshot.id.clone());

    for call in tool_calls {
        let Some(name) = call.pointer("/function/name").and_then(Value::as_str) else {
            continue;
        };
        let args: Value = call
            .pointer("/function/arguments")
            .and_then(Value::as_str)
            .and_then(|text| serde_json::from_str(text).ok())
            .unwrap_or(Value::Null);
        let stage = if is_research_tool(name) {
            Some(CaptureStage::Research)
        } else if name == "platform/validate" {
            Some(validate_stage(
                args.get("kind").and_then(Value::as_str),
                flow,
            ))
        } else if name == "platform/write" {
            Some(write_stage(args.get("kind").and_then(Value::as_str), flow))
        } else if name == "platforms/reload" {
            Some(CaptureStage::Profile)
        } else {
            None
        };
        if let Some(stage) = stage {
            if let Some(step) = stages.iter_mut().find(|step| step.stage == stage) {
                if step.state != StageState::Done {
                    step.state = StageState::Active;
                }
            }
        }
    }

    rebuild(flow, stages, id)
}

/// Every stage of the flow, `Pending`.
fn pending_stages(flow: CaptureFlow) -> Vec<CaptureStep> {
    CaptureStage::for_flow(flow)
        .iter()
        .map(|stage| CaptureStep {
            stage: *stage,
            state: StageState::Pending,
            detail: None,
            evidence: None,
        })
        .collect()
}

/// The tools a capture reaches for while it is still finding out: the two search doors, a bundled
/// process and the terminal that reads what it wrote. Anything else a capture can call is one of
/// the three platform tools, which name their own stage.
fn is_research_tool(tool: &str) -> bool {
    tool.starts_with("search/")
        || tool.starts_with("registry/")
        || matches!(
            tool,
            "process_spawn" | "terminal_execute" | "terminal_get_output" | "process_wait"
        )
}

/// The validation stage a `kind` names, or the flow's own half when the tool did not say.
///
/// `platform/validate` infers the kind from the document when the caller left it out, so a chip
/// document handed to a board capture still validates as a chip — and the flow's own half is only
/// the fallback for a call whose kind never reached the door at all.
fn validate_stage(kind: Option<&str>, flow: CaptureFlow) -> CaptureStage {
    match kind {
        Some("chip") => CaptureStage::ChipValidate,
        Some("board") => CaptureStage::BoardValidate,
        _ => match flow {
            CaptureFlow::Chip => CaptureStage::ChipValidate,
            CaptureFlow::Board => CaptureStage::BoardValidate,
        },
    }
}

/// The write stage a `kind` names — the argument the door requires, so this is the same word the
/// write itself was dispatched with.
fn write_stage(kind: Option<&str>, flow: CaptureFlow) -> CaptureStage {
    match kind {
        Some("chip") => CaptureStage::ChipWrite,
        Some("board") => CaptureStage::BoardWrite,
        _ => match flow {
            CaptureFlow::Chip => CaptureStage::ChipWrite,
            CaptureFlow::Board => CaptureStage::BoardWrite,
        },
    }
}

/// A `platform/validate` body as evidence: its refusals, its named gaps, its unconfirmed facts and
/// its two parse errors.
fn evidence_from(body: &Value) -> CaptureEvidence {
    let strings = |key: &str| -> Vec<String> {
        body.get(key)
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    };
    let text = |key: &str| -> Option<String> {
        body.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    };
    CaptureEvidence {
        refusals: strings("refusals"),
        missing: strings("missing"),
        unconfirmed: strings("unconfirmed"),
        schema_error: text("schema_error"),
        parse_error: text("parse_error"),
        error: text("error"),
    }
}

/// A `platform/write` body as evidence: the diagnostic that validated the document **plus** the
/// write's own refusal — "already exists; pass `overwrite: true`" is a refusal a valid document
/// still earns, and it lives beside the validation rather than inside it.
fn write_evidence(body: &Value) -> CaptureEvidence {
    let mut evidence = body
        .get("validation")
        .map(evidence_from)
        .unwrap_or_default();
    if let Some(error) = body
        .get("error")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|error| !error.is_empty())
    {
        evidence.error = Some(error.to_string());
    }
    evidence
}

/// Put a stage's outcome in place, keeping the evidence the tool carried.
///
/// A passing stage keeps only its **unconfirmed** facts: they are a warning a reader wants
/// ("this pin is from a schematic nobody checked"), and the rest of a passing diagnostic is empty
/// by construction.
fn apply_validated(
    stages: &mut [CaptureStep],
    stage: CaptureStage,
    ok: bool,
    evidence: CaptureEvidence,
) {
    let Some(step) = stages.iter_mut().find(|step| step.stage == stage) else {
        // A chip flow has no board stage, so a board result it somehow got is not this flow's.
        return;
    };
    if ok {
        let unconfirmed = evidence.unconfirmed;
        step.state = StageState::Done;
        if unconfirmed.is_empty() {
            step.detail = None;
            step.evidence = None;
        } else {
            step.detail = Some(format!("{} fact(s) to confirm", unconfirmed.len()));
            step.evidence = Some(CaptureEvidence {
                unconfirmed,
                ..CaptureEvidence::default()
            });
        }
    } else {
        step.state = StageState::Failed;
        step.detail = evidence.summary();
        step.evidence = if evidence.is_empty() {
            None
        } else {
            Some(evidence)
        };
    }
}

/// A stage's state, when the stage is part of the flow.
fn settle(
    stages: &mut [CaptureStep],
    stage: CaptureStage,
    state: StageState,
    evidence: Option<CaptureEvidence>,
) {
    if let Some(step) = stages.iter_mut().find(|step| step.stage == stage) {
        step.state = state;
        step.evidence = evidence;
    }
}

/// The snapshot a set of stages implies.
///
/// Three derived facts live here and only here, so the stepper, the activity line and the loop's
/// own completion check cannot drift apart:
///
///  * the **chip half is optional in a board flow** — once the board half has begun, a chip stage
///    that was never reached is `Skipped` rather than `Pending`, because the board's silicon was
///    already in the catalogue;
///  * the flow is **complete** when the stage that owns its artifact is `Done`;
///  * the **outcome** is the capture, or the first stage that refused.
fn rebuild(flow: CaptureFlow, mut stages: Vec<CaptureStep>, id: Option<String>) -> CaptureSnapshot {
    if flow == CaptureFlow::Board {
        let board_began = stages.iter().any(|step| {
            matches!(
                step.stage,
                CaptureStage::BoardValidate | CaptureStage::BoardWrite
            ) && step.state != StageState::Pending
        });
        if board_began {
            for step in stages.iter_mut() {
                if matches!(
                    step.stage,
                    CaptureStage::ChipValidate | CaptureStage::ChipWrite
                ) && step.state == StageState::Pending
                {
                    step.state = StageState::Skipped;
                }
            }
        }
    }
    let terminal = flow.terminal();
    let complete = stages
        .iter()
        .any(|step| step.stage == terminal && step.state == StageState::Done);
    let outcome = if complete {
        Some(CaptureOutcome::Captured(id.clone().unwrap_or_default()))
    } else {
        stages
            .iter()
            .find(|step| step.state == StageState::Failed)
            .map(|step| CaptureOutcome::Failed(step.stage))
    };
    CaptureSnapshot {
        flow,
        stages,
        id,
        complete,
        outcome,
        waiting: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn result(tool: &str, body: Value) -> Value {
        json!({ "tool_name": tool, "result": body })
    }

    fn call(name: &str, args: Value) -> Value {
        json!({
            "id": format!("call-{name}"),
            "function": { "name": name, "arguments": args.to_string() },
        })
    }

    fn board_validate(ok: bool, refusals: Vec<&str>) -> Value {
        result(
            "platform/validate",
            json!({
                "ok": ok,
                "kind": "board",
                "id": "my-c6-board",
                "name": "My C6 Board",
                "parse_error": Value::Null,
                "schema_error": Value::Null,
                "missing": [],
                "refusals": refusals,
                "unconfirmed": [],
            }),
        )
    }

    fn board_write() -> Value {
        result(
            "platform/write",
            json!({
                "ok": true, "written": true, "graph": true,
                "validation": {
                    "ok": true, "kind": "board", "id": "my-c6-board", "name": "My C6 Board",
                    "parse_error": Value::Null, "schema_error": Value::Null,
                    "missing": [], "refusals": [], "unconfirmed": [],
                },
            }),
        )
    }

    fn state_of(snapshot: &CaptureSnapshot, stage: CaptureStage) -> StageState {
        snapshot
            .stages
            .iter()
            .find(|step| step.stage == stage)
            .map(|step| step.state)
            .expect("stage is part of the flow")
    }

    #[test]
    fn a_clean_board_capture_walks_every_stage() {
        let flow = CaptureFlow::Board;
        let chip = json!({
            "ok": true, "kind": "chip", "id": "esp32-c6", "name": "ESP32-C6",
            "parse_error": Value::Null, "schema_error": Value::Null,
            "missing": [], "refusals": [], "unconfirmed": [],
        });
        let mut snapshot =
            capture_snapshot(flow, None, &[result("platform/validate", chip.clone())]);
        assert_eq!(
            state_of(&snapshot, CaptureStage::ChipValidate),
            StageState::Done
        );
        assert_eq!(
            state_of(&snapshot, CaptureStage::BoardValidate),
            StageState::Pending
        );
        assert!(
            !snapshot.complete,
            "a chip write is not the board's artifact"
        );

        snapshot = capture_snapshot(
            flow,
            Some(&snapshot),
            &[result(
                "platform/write",
                json!({ "ok": true, "written": true, "validation": chip }),
            )],
        );
        assert_eq!(
            state_of(&snapshot, CaptureStage::ChipWrite),
            StageState::Done
        );
        assert!(!snapshot.complete);

        snapshot = capture_snapshot(flow, Some(&snapshot), &[board_validate(true, vec![])]);
        assert_eq!(
            state_of(&snapshot, CaptureStage::BoardValidate),
            StageState::Done
        );

        snapshot = capture_snapshot(flow, Some(&snapshot), &[board_write()]);
        assert_eq!(
            state_of(&snapshot, CaptureStage::BoardWrite),
            StageState::Done
        );
        assert!(snapshot.complete);
        assert_eq!(
            snapshot.outcome,
            Some(CaptureOutcome::Captured("my-c6-board".to_string()))
        );

        snapshot = capture_snapshot(
            flow,
            Some(&snapshot),
            &[result(
                "platforms/reload",
                json!({ "ok": true, "count": 3, "profile": { "capabilities": [] } }),
            )],
        );
        assert_eq!(state_of(&snapshot, CaptureStage::Profile), StageState::Done);
        assert!(
            snapshot.complete,
            "the read-back does not un-capture the entry"
        );
    }

    #[test]
    fn a_chip_capture_has_no_board_half_and_no_read_back() {
        assert_eq!(
            CaptureStage::for_flow(CaptureFlow::Chip),
            &[
                CaptureStage::Research,
                CaptureStage::ChipValidate,
                CaptureStage::ChipWrite,
            ]
        );
        let snapshot = capture_snapshot(
            CaptureFlow::Chip,
            None,
            &[result(
                "platform/validate",
                json!({
                    "ok": true, "kind": "chip", "id": "esp32-c6", "name": "ESP32-C6",
                    "parse_error": Value::Null, "schema_error": Value::Null,
                    "missing": [], "refusals": [], "unconfirmed": [],
                }),
            )],
        );
        assert!(
            !snapshot
                .stages
                .iter()
                .any(|step| matches!(step.stage, CaptureStage::BoardValidate)),
            "a chip capture runs no board stage"
        );
        assert_eq!(
            state_of(&snapshot, CaptureStage::ChipValidate),
            StageState::Done
        );
    }

    #[test]
    fn a_chip_write_ends_a_chip_capture() {
        let snapshot = capture_snapshot(
            CaptureFlow::Chip,
            None,
            &[result(
                "platform/write",
                json!({
                    "ok": true, "written": true,
                    "validation": {
                        "ok": true, "kind": "chip", "id": "esp32-c6", "name": "ESP32-C6",
                        "parse_error": Value::Null, "schema_error": Value::Null,
                        "missing": [], "refusals": [], "unconfirmed": [],
                    },
                }),
            )],
        );
        assert!(snapshot.complete);
        assert_eq!(
            snapshot.outcome,
            Some(CaptureOutcome::Captured("esp32-c6".to_string()))
        );
    }

    #[test]
    fn a_board_with_silicon_already_in_the_catalogue_skips_the_chip_half() {
        let snapshot = capture_snapshot(CaptureFlow::Board, None, &[board_validate(true, vec![])]);
        assert_eq!(
            state_of(&snapshot, CaptureStage::ChipValidate),
            StageState::Skipped
        );
        assert_eq!(
            state_of(&snapshot, CaptureStage::ChipWrite),
            StageState::Skipped
        );
        assert_eq!(
            state_of(&snapshot, CaptureStage::BoardValidate),
            StageState::Done
        );
        assert!(!snapshot.complete, "no board write yet");
    }

    #[test]
    fn a_refused_validation_fails_its_stage_with_the_refusals_the_model_was_handed() {
        let refusal = "`target_triple` names another chip — should be riscv32imc-esp-espidf";
        let snapshot = capture_snapshot(
            CaptureFlow::Board,
            None,
            &[result(
                "platform/validate",
                json!({
                    "ok": false, "kind": "chip", "id": "esp32-c6", "name": "ESP32-C6",
                    "parse_error": Value::Null, "schema_error": Value::Null,
                    "missing": ["architecture.target_triple"],
                    "refusals": [refusal],
                    "unconfirmed": [],
                }),
            )],
        );
        let step = snapshot
            .stages
            .iter()
            .find(|step| step.stage == CaptureStage::ChipValidate)
            .expect("chip validation");
        assert_eq!(step.state, StageState::Failed);
        assert_eq!(step.detail.as_deref(), Some(refusal));
        assert_eq!(
            step.evidence.as_ref().map(|e| e.refusals.clone()),
            Some(vec![refusal.to_string()])
        );
        assert_eq!(
            step.evidence.as_ref().map(|e| e.missing.clone()),
            Some(vec!["architecture.target_triple".to_string()])
        );
        assert_eq!(
            snapshot.outcome,
            Some(CaptureOutcome::Failed(CaptureStage::ChipValidate))
        );
        assert!(!snapshot.complete);
    }

    #[test]
    fn a_write_refused_for_an_existing_entry_fails_the_write_stage() {
        let snapshot = capture_snapshot(
            CaptureFlow::Board,
            None,
            &[result(
                "platform/write",
                json!({
                    "ok": false, "written": false,
                    "error": "already exists; pass `overwrite: true` to replace it",
                    "validation": {
                        "ok": true, "kind": "board", "id": "my-c6-board", "name": "My C6 Board",
                        "parse_error": Value::Null, "schema_error": Value::Null,
                        "missing": [], "refusals": [], "unconfirmed": [],
                    },
                }),
            )],
        );
        let step = snapshot
            .stages
            .iter()
            .find(|step| step.stage == CaptureStage::BoardWrite)
            .expect("board write");
        assert_eq!(step.state, StageState::Failed);
        assert_eq!(
            step.detail.as_deref(),
            Some("already exists; pass `overwrite: true` to replace it")
        );
        assert_eq!(
            snapshot.outcome,
            Some(CaptureOutcome::Failed(CaptureStage::BoardWrite))
        );
    }

    #[test]
    fn a_profile_that_does_not_resolve_fails_the_read_back() {
        let snapshot = capture_snapshot(
            CaptureFlow::Board,
            None,
            &[result(
                "platforms/reload",
                json!({
                    "ok": true, "count": 3,
                    "profile_error": "board `my-c6-board` has no chip `esp32-c6` in the catalogue",
                }),
            )],
        );
        let step = snapshot
            .stages
            .iter()
            .find(|step| step.stage == CaptureStage::Profile)
            .expect("profile");
        assert_eq!(step.state, StageState::Failed);
        assert_eq!(
            snapshot.outcome,
            Some(CaptureOutcome::Failed(CaptureStage::Profile))
        );
    }

    #[test]
    fn a_reload_with_no_board_names_no_profile_and_changes_nothing() {
        let snapshot = capture_snapshot(
            CaptureFlow::Board,
            None,
            &[result(
                "platforms/reload",
                json!({ "ok": true, "count": 3 }),
            )],
        );
        assert_eq!(
            state_of(&snapshot, CaptureStage::Profile),
            StageState::Pending
        );
        assert_eq!(snapshot.outcome, None);
    }

    #[test]
    fn unconfirmed_facts_are_a_warning_on_a_passing_stage_not_a_failure() {
        let snapshot = capture_snapshot(
            CaptureFlow::Board,
            None,
            &[result(
                "platform/validate",
                json!({
                    "ok": true, "kind": "board", "id": "my-c6-board", "name": "My C6 Board",
                    "parse_error": Value::Null, "schema_error": Value::Null,
                    "missing": [], "refusals": [],
                    "unconfirmed": ["pins.i2c.sda: schematic p.2"],
                }),
            )],
        );
        let step = snapshot
            .stages
            .iter()
            .find(|step| step.stage == CaptureStage::BoardValidate)
            .expect("board validation");
        assert_eq!(step.state, StageState::Done);
        assert_eq!(step.detail.as_deref(), Some("1 fact(s) to confirm"));
        assert_eq!(
            step.evidence.as_ref().map(|e| e.unconfirmed.clone()),
            Some(vec!["pins.i2c.sda: schematic p.2".to_string()])
        );
        assert_eq!(snapshot.outcome, None);
    }

    #[test]
    fn the_round_about_to_run_marks_its_stage_active_and_a_retry_reopens_a_failure() {
        let refused = capture_snapshot(
            CaptureFlow::Board,
            None,
            &[result(
                "platform/validate",
                json!({
                    "ok": false, "kind": "chip", "id": "esp32-c6", "name": "ESP32-C6",
                    "parse_error": Value::Null, "schema_error": Value::Null,
                    "missing": [], "refusals": ["`cpu` names another target"],
                    "unconfirmed": [],
                }),
            )],
        );
        assert_eq!(
            state_of(&refused, CaptureStage::ChipValidate),
            StageState::Failed
        );
        let active = capture_active(
            CaptureFlow::Board,
            Some(&refused),
            &[call(
                "platform/validate",
                json!({ "kind": "chip", "yaml": "…" }),
            )],
        );
        assert_eq!(
            state_of(&active, CaptureStage::ChipValidate),
            StageState::Active
        );
        assert_eq!(active.outcome, None, "a retry is not a verdict");
        // Nothing else moved: research was never run, the board half was never reached.
        assert_eq!(
            state_of(&active, CaptureStage::Research),
            StageState::Pending
        );
        assert_eq!(
            state_of(&active, CaptureStage::BoardValidate),
            StageState::Pending
        );
    }

    #[test]
    fn the_round_before_a_write_names_the_stage_from_the_callers_kind() {
        let snapshot = capture_active(
            CaptureFlow::Board,
            None,
            &[
                call("platform/validate", json!({ "kind": "board", "yaml": "…" })),
                call("platform/write", json!({ "kind": "board", "content": "…" })),
            ],
        );
        assert_eq!(
            state_of(&snapshot, CaptureStage::BoardValidate),
            StageState::Active
        );
        assert_eq!(
            state_of(&snapshot, CaptureStage::BoardWrite),
            StageState::Active
        );
        assert_eq!(
            state_of(&snapshot, CaptureStage::ChipWrite),
            StageState::Skipped
        );
    }

    #[test]
    fn research_is_done_once_a_round_of_research_tools_ran() {
        let snapshot = capture_snapshot(
            CaptureFlow::Board,
            None,
            &[
                result("search/web", json!({ "hits": [] })),
                result("terminal_get_output", json!({ "output": "…" })),
            ],
        );
        assert_eq!(
            state_of(&snapshot, CaptureStage::Research),
            StageState::Done
        );
        assert_eq!(snapshot.outcome, None);
    }

    #[test]
    fn a_question_marks_the_flow_at_rest_without_naming_a_stage() {
        let settled = capture_snapshot(CaptureFlow::Board, None, &[board_validate(true, vec![])]);
        let waiting = settled.clone().waiting();
        assert!(waiting.waiting);
        assert_eq!(
            waiting.stages, settled.stages,
            "a question moves no stage: nothing in the results says what it is about"
        );
        assert_eq!(waiting.outcome, None);
        assert_eq!(waiting.to_json()["waiting"], json!(true));
        assert_eq!(waiting.level(), "info");

        // The next round is a fresh snapshot, so the flow is no longer at rest.
        let resumed = capture_active(
            CaptureFlow::Board,
            Some(&waiting),
            &[call(
                "platform/write",
                json!({ "kind": "board", "content": "…" }),
            )],
        );
        assert!(!resumed.waiting);
        assert_eq!(resumed.to_json()["waiting"], json!(false));
        assert_eq!(
            state_of(&resumed, CaptureStage::BoardValidate),
            StageState::Done
        );
        assert_eq!(
            state_of(&resumed, CaptureStage::BoardWrite),
            StageState::Active
        );
    }

    #[test]
    fn a_dispatcher_error_names_no_stage_and_changes_nothing() {
        let before = capture_snapshot(CaptureFlow::Board, None, &[board_validate(true, vec![])]);
        let after = capture_snapshot(
            CaptureFlow::Board,
            Some(&before),
            &[json!({
                "tool_name": "platform/write",
                "error": "platform/write: 'kind' is required (board|chip)",
            })],
        );
        assert_eq!(after.stages, before.stages);
    }

    #[test]
    fn the_payload_is_the_shape_the_sheet_decodes() {
        let snapshot = capture_snapshot(
            CaptureFlow::Board,
            None,
            &[result(
                "platform/validate",
                json!({
                    "ok": false, "kind": "board", "id": "my-c6-board", "name": "My C6 Board",
                    "parse_error": Value::Null, "schema_error": Value::Null,
                    "missing": [],
                    "refusals": ["pins: `sda` is not a pin"],
                    "unconfirmed": [],
                }),
            )],
        );
        let payload = snapshot.to_json();
        assert_eq!(payload["flow"], json!("board"));
        assert_eq!(payload["complete"], json!(false));
        assert_eq!(payload["outcome"]["kind"], json!("failed"));
        assert_eq!(payload["outcome"]["stage"], json!("board_validate"));
        let stages = payload["stages"].as_array().expect("stages");
        assert_eq!(stages.len(), 6);
        assert_eq!(stages[0]["stage"], json!("research"));
        assert_eq!(stages[0]["state"], json!("pending"));
        let validation = stages
            .iter()
            .find(|stage| stage["stage"] == json!("board_validate"))
            .expect("board validation");
        assert_eq!(validation.get("state"), Some(&json!("failed")));
        assert_eq!(
            validation
                .pointer("/evidence/refusals/0")
                .and_then(Value::as_str),
            Some("pins: `sda` is not a pin")
        );
    }

    #[test]
    fn the_activity_line_reads_the_snapshot_against_the_one_before_it() {
        let refused = capture_snapshot(
            CaptureFlow::Board,
            None,
            &[result(
                "platform/validate",
                json!({
                    "ok": false, "kind": "board", "id": "my-c6-board", "name": "My C6 Board",
                    "parse_error": Value::Null, "schema_error": Value::Null,
                    "missing": [], "refusals": ["pins: `sda` is not a pin"],
                    "unconfirmed": [],
                }),
            )],
        );
        assert_eq!(
            refused.summary_after(None),
            "✗ Board validation: pins: `sda` is not a pin"
        );
        assert_eq!(refused.level(), "error");

        let captured = capture_snapshot(CaptureFlow::Board, Some(&refused), &[board_write()]);
        assert_eq!(
            captured.summary_after(Some(&refused)),
            "✓ captured `my-c6-board`"
        );
        assert_eq!(captured.level(), "finished");

        let done = capture_snapshot(CaptureFlow::Board, None, &[board_validate(true, vec![])]);
        assert_eq!(done.summary_after(None), "✓ Board validation");
        assert_eq!(done.level(), "info");
    }
}
