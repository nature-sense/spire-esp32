// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! CoordinatorActor — main orchestrator that routes JSON-RPC methods to actors.
//!
//! The coordinator receives JSON-RPC requests from the transport layer and
//! dispatches them to the appropriate actor (chat, tools, mcp_client, llm, etc.).

use async_trait::async_trait;
use regex::Regex;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;

use crate::actors::capture_flow::{capture_active, capture_snapshot, CaptureFlow, CaptureSnapshot};
use crate::actors::system::SystemMessage;
use crate::subsystems::planning::intent_router::{IntentRouterMessage, RouteResult};
use crate::subsystems::planning::plan_orchestrator::PlanOrchestratorMessage;
use crate::subsystems::project::project_query::ProjectQueryMessage;
use spire_core::actors::tool_providers::ToolRouterMessage;
use spire_core::actors::tools::ToolsMessage;
use spire_core::actors::Actor;
use spire_core::models::memory_graph::{McpConfigFile, McpServerConfigEntry};
use spire_core::subsystems::chat::chat::ChatMessage;
use spire_core::subsystems::graph::memory_graph::MemoryGraphMessage;
use spire_core::subsystems::llm::llm::{LlmMessage, LlmUsage};
use spire_core::subsystems::mcp::mcp_client::McpClientMessage;
use spire_core::transport::socket::TransportMessage;

// FFI-inline RPC handlers moved into this single router (see `SetFfiDeps`).
use crate::ffi::{populate_target_graph, resolve_project_root, serialize_analysis};
use crate::subsystems::build::build_manager::BuildEventLogMessage;
use crate::subsystems::project::composition_graph::{DesignFreshness, DesignSource};
use crate::subsystems::project::decision::freshness_json;
use crate::subsystems::project::project_analyzer::ProjectAnalysis;
use crate::subsystems::project::project_analyzer::ProjectAnalyzerMessage;
use crate::subsystems::project::project_build::ProjectBuildMessage;
use crate::subsystems::project::project_creation::ProjectCreationMessage;
use crate::subsystems::project::project_sync::ProjectSyncMessage;
use crate::subsystems::project::spec_design::SpecDesignMessage;
use spire_core::actors::rag::{RagChunkResult, RagMessage};
use spire_core::subsystems::tools::file_watcher::{FileChangeNotification, FileWatcherMessage};

/// Messages for the Coordinator actor.
pub enum CoordinatorMessage {
    /// Handle a JSON-RPC request from the extension.
    HandleRequest {
        method: String,
        params: serde_json::Value,
        response_tx: tokio::sync::oneshot::Sender<serde_json::Value>,
    },
    /// Attach the app-only dispatch dependencies so the FFI-inline RPC methods
    /// (`project/open`, `createProject/*`, `rag/*`, …) can be routed here too.
    /// The FFI composition root sends this once at startup, before any request;
    /// the standalone binary never sends it (its extension flow uses the tools/
    /// coordinator methods, so the moved handlers return a clear error there).
    SetFfiDeps {
        /// The typed app-only senders, resolved once by the FFI composition root.
        deps: Box<CoordinatorFfiDeps>,
        /// `Box`, not `Arc`: the coordinator is the sole owner after this message, and a
        /// boxed pointer keeps this variant small (`FfiSharedState` embeds the last
        /// `ProjectAnalysis`, which would otherwise bloat the whole message enum).
        state: Box<FfiSharedState>,
    },
    /// Attach the UI's **activity log**: the same build-event log the Swift pane streams for a
    /// build, so a model writing code and the compiler checking it land in one scrolling
    /// timeline instead of two channels.
    ///
    /// Sent by the FFI composition root once at startup. The standalone binary never sends it,
    /// so `activity` traces and nothing is pushed anywhere.
    SetActivitySink {
        tx: mpsc::Sender<BuildEventLogMessage>,
    },
    /// Shut down the coordinator.
    Shutdown,
}

/// App-only state that lets the coordinator handle the FFI-inline RPC methods
/// so ALL method routing lives in this one router instead of a parallel
/// dispatch path in `ffi.rs::process_json_request`.
///
/// **Owned by the coordinator.** The FFI composition root builds one and hands it
/// over in `CoordinatorMessage::SetFfiDeps`; it is not an `Arc` and nothing else
/// holds it afterwards. The two `Mutex`es are therefore single-owner interior
/// mutability (the handlers take `&self`), not state shared between actors — the
/// mailbox is the only path in, exactly as the actor pattern requires.
pub struct FfiSharedState {
    /// Currently opened project root (set by `project/open`).
    pub project_root: std::sync::Mutex<Option<PathBuf>>,
    /// Latest project analysis (set by `project/open` / `AnalyzeProject`).
    pub analysis: std::sync::Mutex<Option<ProjectAnalysis>>,
    /// File-watcher output channel (`project/open` StartWatching).
    pub watcher_out_tx: mpsc::Sender<FileChangeNotification>,
}

/// Typed, compile-time app-only dependencies for the FFI-inline RPC handlers.
///
/// This replaces the stringly-typed `Arc<ServiceRegistry>` + `"name"` lookups the
/// handlers used to do: every sender the coordinator needs from the FFI composition
/// root arrives as a concrete `mpsc::Sender`, so a missing or mistyped dependency is
/// a compile error rather than a silent `dummy_tx` fallback or a name that drifts
/// from the registration site. The FFI composition root builds one from the senders
/// it already holds when it spawns the actors and hands it over in
/// `CoordinatorMessage::SetFfiDeps`; the standalone binary never sends it, so these
/// handlers return a clear "deps not attached" error there.
pub struct CoordinatorFfiDeps {
    /// Project graph (also the graph a constructor-written project gets).
    pub memory_graph_tx: mpsc::Sender<MemoryGraphMessage>,
    /// Shared user-level knowledge store (`~/.spire/knowledge`).
    pub knowledge_graph_tx: mpsc::Sender<MemoryGraphMessage>,
    /// The component library's own store (`<libraryRoot>/.spire/data`).
    pub library_graph_tx: mpsc::Sender<MemoryGraphMessage>,
    /// Semantic project-query actor.
    pub project_query_tx: mpsc::Sender<ProjectQueryMessage>,
    /// Project scaffolding / planning actor.
    pub project_creation_tx: mpsc::Sender<ProjectCreationMessage>,
    /// Project analysis (disk scan) actor.
    pub project_analyzer_tx: mpsc::Sender<ProjectAnalyzerMessage>,
    /// Build actor (keeps the project root in sync for relative build paths).
    pub project_build_tx: mpsc::Sender<ProjectBuildMessage>,
    /// Project sync actor (git / build-system glue).
    pub project_sync_tx: mpsc::Sender<ProjectSyncMessage>,
    /// File watcher (`StartWatching` / `StopWatching`).
    pub tools_watcher_tx: mpsc::Sender<FileWatcherMessage>,
    /// RAG actor (semantic search, interface lookup, ingest).
    pub rag_tx: mpsc::Sender<RagMessage>,
}

/// The round budget a `board/capture` turn gets.
///
/// A capture is research → validate → write → validate → write → reload → fix-and-repeat. That
/// routinely needs more rounds than an ordinary chat turn, so a capture gets a larger budget; the
/// chat cap otherwise capped a correct capture out before the board was written. 32 still starved
/// the heaviest path — a board whose chip is new needs research (vendor page, wiki, registry,
/// schematic) plus a chip write *and* a board write plus the validate/fix loops — which surfaced as
/// "I ran out of steps" on a XIAO-class capture. 64 leaves room for the research and one or two
/// correction passes without letting a stuck loop run unbounded.
///
/// Public so the system-flow test can script exactly this many tool rounds: the test proves the
/// loop stops at its budget, and a private constant would let the two drift apart.
pub const CAPTURE_TOOL_ROUNDS: usize = 64;

/// The budget for a `component/create` turn.
///
/// Shorter than [`CAPTURE_TOOL_ROUNDS`] on purpose: a component needs research (its own
/// `device-facts` document, then the datasheet) and **one** write — the skeleton — plus, when the
/// user asked for the code as well, a fill that the host test gates. 32 leaves room for a datasheet
/// extraction and a correction pass without letting a stuck loop run unbounded.
pub const COMPONENT_CREATE_TOOL_ROUNDS: usize = 32;

/// Where the `component/create` flow has got to, and — once the skeleton exists — which component it
/// is about.
///
/// The flow spans turns, and it has to: its first stage ends with the model asking whether the code
/// is wanted as well, and the sentence that answers ("yes please", "now write it", "go ahead") names
/// no component, no kind and no intent pattern. State is the only door that sentence has, so the
/// flow remembers what the add reported rather than re-detecting anything.
///
/// The identity is the **add's own** — its `component`, `kind` and `root` — because the guidance for
/// the filling stage has to name them and the completion check has to tell a kept fill of *this*
/// component from any other edit. A `bool` said *that* a create was open; it could never say *which*.
///
/// The flow has three stages because the work has three: decide and add (a write), fill and pass the
/// gate (a write the tool proves), and read the record the fill left (a read that decides nothing).
/// The last one exists so a component authoring turn ends with **one** artifact and **one** verdict
/// for each question it raised — the host test for the code, `provenance_problems` for the record —
/// rather than a model's summary standing in for either.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ComponentFlow {
    /// The component is still being decided and added: `idf_add_component` has not returned its
    /// files yet, so there is nothing to fill and nothing to name. The create guidance asks what it
    /// should be, and the turn ends on the add.
    Adding,
    /// The skeleton is in the library: the code the host test gates is what is left. `kind` is the
    /// string the add reported (`"driver"` / `"library"`), because it is read back out as prose in
    /// the guidance and never matched against a type.
    Filling {
        name: String,
        kind: String,
        root: String,
    },
    /// The fill was **kept**: the component's own host test accepted the code, so what is left is
    /// what the component's *record* says about it.
    ///
    /// This is not a second gate. The gate already spoke, and `idf_component_audit` answers a
    /// different question — can the record be followed (`provenance_problems`: the kind the
    /// manifest states, the device a driver has, the documents its facts stand on). Keeping the two
    /// stages apart is the point: a model asked to judge the record in prose could contradict the
    /// row and the pane it was shown, while the audit's `problems` is one answer all three read.
    ///
    /// The identity is carried over from [`Self::Filling`] rather than re-read, because an audit is
    /// asked *about a component* and the name the add reported is the one it must be asked about.
    Auditing {
        name: String,
        kind: String,
        root: String,
    },
}

impl ComponentFlow {
    /// The component a fill turn is about, when the add has landed.
    fn filling(&self) -> Option<(&str, &str, &str)> {
        match self {
            ComponentFlow::Filling { name, kind, root } => {
                Some((name.as_str(), kind.as_str(), root.as_str()))
            }
            _ => None,
        }
    }

    /// The component an audit turn is about: the fill has been kept, and the record's own answer is
    /// what is left.
    ///
    /// Separate from [`Self::filling`] rather than widened into it, because the two stages append
    /// different guidance and end on different artifacts — an audit is a read, a fill is a write,
    /// and a `Filling` turn handed the audit section would be told to stop before it wrote.
    fn auditing(&self) -> Option<(&str, &str, &str)> {
        match self {
            ComponentFlow::Auditing { name, kind, root } => {
                Some((name.as_str(), kind.as_str(), root.as_str()))
            }
            _ => None,
        }
    }
}

/// The one transition the flow makes on a round of tool results: `Adding` → `Filling` when the add
/// returns its files, `Filling` → `Auditing` when a fill of that component is kept, and **closed**
/// (`None`) when the record the fill left is audited clean — or repaired.
///
/// Returns the flow as the round leaves it, and whether the round **kept** a fill — the second value
/// is the app's cue to re-read component status, for the same reason a create is one.
///
/// Five properties are the whole design:
///
///  * the identity comes from the result, not from the request — `component`, `kind` and `root` are
///    what the add actually wrote, so a caller that omitted `root` still learns the real library;
///  * a **refused** edit changes nothing. The tree was rolled back byte for byte, so the natural next
///    sentence is a retry, and a flow that closed on a refusal would hand that retry to ordinary chat
///    with the whole toolbelt and no guidance;
///  * a **kept** fill moves the flow to `Auditing` instead of closing it: the gate has spoken, and the
///    record — the thing `idf_component_audit` reads — has not been asked yet;
///  * the audit closes the flow **only** when this component's entry reports no `problems`. A finding
///    keeps it open, because "fix it" reaches `idf_component_repair` through this state and nothing
///    else, and a repair that lands (`repaired` / `clean`) closes it;
///  * an answer about **another** component changes nothing. An audit of the whole library and an
///    error both leave the flow where it was: only an entry naming this component is evidence.
///
/// `up_to_date` needs no arm of its own: an edit whose files already said what was asked is
/// `success: true`, and the component is filled either way.
pub fn component_flow_after(
    mut flow: Option<ComponentFlow>,
    tool_results: &[serde_json::Value],
) -> (Option<ComponentFlow>, bool) {
    let mut kept_fill = false;
    for result in tool_results {
        let tool = result
            .get("tool_name")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let text = |key: &str| {
            result
                .pointer(&format!("/result/{key}"))
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .trim()
                .to_string()
        };
        match tool {
            "idf_add_component" => {
                let wrote_files = result
                    .pointer("/result/files")
                    .and_then(|v| v.as_array())
                    .map(|files| !files.is_empty())
                    .unwrap_or(false);
                if !wrote_files {
                    continue;
                }
                let (name, kind, root) = (text("component"), text("kind"), text("root"));
                // A result that does not name what it wrote cannot be filled by name later, and a
                // flow that guessed would name the wrong component. Staying in `Adding` is honest:
                // the create guidance still holds, and the next turn asks rather than assumes.
                if name.is_empty() || root.is_empty() {
                    continue;
                }
                flow = Some(ComponentFlow::Filling { name, kind, root });
            }
            "idf_component_edit" => {
                if result.pointer("/result/success").and_then(|v| v.as_bool()) != Some(true) {
                    continue;
                }
                let edited = text("component");
                match &flow {
                    // A kept edit of the component this flow added is the fill it was waiting for —
                    // and the gate having spoken is exactly what makes the record the next question.
                    Some(ComponentFlow::Filling { name, kind, root })
                        if edited.is_empty() || edited == *name =>
                    {
                        kept_fill = true;
                        flow = Some(ComponentFlow::Auditing {
                            name: name.clone(),
                            kind: kind.clone(),
                            root: root.clone(),
                        });
                    }
                    // A kept edit during `Adding` — the add was refused because the component
                    // already exists, and the model filled it instead — completes the create too:
                    // the user asked for a component and the component now has code that passed
                    // its gate. Nothing in this result names the kind or the library the edit
                    // resolved, so the record's answer is left to ordinary chat rather than guessed
                    // at: an audit asked about a guessed root reads the wrong store.
                    Some(ComponentFlow::Adding) => {
                        kept_fill = true;
                        flow = None;
                    }
                    _ => {}
                }
            }
            // The record's own answer, for the component this flow filled. A clean record is the
            // flow's end; a finding keeps it in `Auditing`, because the correction — and the words a
            // person needs in order to ask for one — live on the other side of that state.
            "idf_component_audit" => {
                let Some(entry) = provenance_entry(flow.as_ref(), result) else {
                    continue;
                };
                let problems = entry
                    .get("problems")
                    .and_then(|v| v.as_array())
                    .map(|problems| problems.len())
                    // An entry without `problems` is not something this transition understands;
                    // treating it as a finding keeps the flow open rather than closing on a structure
                    // that was not read.
                    .unwrap_or(1);
                if problems == 0 {
                    flow = None;
                }
            }
            // The one correction that is computable. `clean` means there was nothing to correct and
            // `repaired` that the correction landed; `refused` writes nothing and carries the reason,
            // so the flow stays open for the sentence that answers it.
            "idf_component_repair" => {
                let Some(entry) = provenance_entry(flow.as_ref(), result) else {
                    continue;
                };
                match entry.get("outcome").and_then(|v| v.as_str()) {
                    Some("clean") | Some("repaired") => flow = None,
                    _ => {}
                }
            }
            _ => {}
        }
    }
    (flow, kept_fill)
}

/// This flow's component as a provenance answer lists it, or `None` when the answer is about
/// something else.
///
/// Both `audit_answer` and `repair_answer` list one entry per component under `components`, and each
/// names the component by its **ident** (`ident_of`). The comparison is therefore made on idents: a
/// flow that added `SHT-20` and an audit that reports `sht_20` are about the same component, and an
/// audit of the whole library is only evidence for the entry that names this one. An `error` answer
/// has no `components` at all, so it is not evidence for anything.
fn provenance_entry<'a>(
    flow: Option<&ComponentFlow>,
    result: &'a serde_json::Value,
) -> Option<&'a serde_json::Value> {
    let name = match flow? {
        ComponentFlow::Auditing { name, .. } => name,
        _ => return None,
    };
    let ident = crate::build::idf_projects::ident_of(name);
    result
        .pointer("/result/components")
        .and_then(|v| v.as_array())
        .and_then(|entries| {
            entries.iter().find(|entry| {
                entry
                    .get("component")
                    .and_then(|v| v.as_str())
                    .map(|reported| crate::build::idf_projects::ident_of(reported) == ident)
                    .unwrap_or(false)
            })
        })
}

/// The budget for an `application/create` turn.
///
/// Shorter than a capture and longer than an ordinary turn, because the flow is **two** doors — a
/// brief and a composition — and each door is a checked round trip that may itself repair (the
/// composition's repair loop is inside the one call). 24 leaves room for a research call or two and
/// the two doors, without letting a model that cannot settle the design loop unbounded.
pub const APPLICATION_CREATE_TOOL_ROUNDS: usize = 24;

/// Where the `application/create` flow has got to.
///
/// The sibling of [`ComponentFlow`], and the same reason it is state rather than a per-turn test:
/// "New application…" sends "create an application", the model asks what it should do, and the answer
/// ("a PM2.5 meter with a touch screen") matches no intent pattern. The flow has **two** stages
/// because the work has two, and the artifact is the second one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApplicationFlow {
    /// The brief is not back yet: the description is what the turn is looking for.
    Describing,
    /// `createProject/BriefApplication` answered, so the person's words are a reading already. The
    /// composition is what is left.
    Briefed,
}

/// The one transition the flow makes on a round of tool results: `Describing` → `Briefed` when a
/// brief comes back, and **closed** (`None`) when a composition comes back.
///
/// Read from the results, never from the answer — the same rule [`component_flow_after`] follows. A
/// result carrying an `error` changes nothing: the door names what was wrong, and the natural next
/// sentence is a correction, which is still this flow's turn.
pub fn application_flow_after(
    mut flow: Option<ApplicationFlow>,
    tool_results: &[serde_json::Value],
) -> Option<ApplicationFlow> {
    for result in tool_results {
        let tool = result
            .get("tool_name")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let body = result.get("result");
        // A door that refused is a problem to correct, not a stage change — and the refusal travels
        // inside the call's own `result` (`{"error": …}`), or as the record's `error`.
        let failed = result.get("error").is_some()
            || body
                .and_then(|body| body.get("error"))
                .map(|error| !error.is_null())
                .unwrap_or(false);
        if failed {
            continue;
        }
        match tool {
            "createProject/BriefApplication" => {
                if body.and_then(|body| body.get("brief")).is_some() {
                    flow = Some(ApplicationFlow::Briefed);
                }
            }
            "createProject/ComposeApplication" => {
                if body.and_then(|body| body.get("spec")).is_some() {
                    flow = None;
                }
            }
            _ => {}
        }
    }
    flow
}

/// Whether a round of tool results **wrote a composition into a tree**.
///
/// `createProject/ComposeApplication` answers `file: { path, written, note }` only when the caller
/// named a `rootDir`, and `written` is `false` for a tree that kept a person's own file. Both facts
/// are the door's, so the flag is read from them rather than from the answer's prose: a design that
/// is not in the tree is not a change the card should read back, and a compose asked for no tree at
/// all wrote nothing to read.
pub fn composition_written(tool_results: &[serde_json::Value]) -> bool {
    tool_results.iter().any(|result| {
        result.get("tool_name").and_then(|v| v.as_str()) == Some("createProject/ComposeApplication")
            && result
                .pointer("/result/file/written")
                .and_then(|v| v.as_bool())
                == Some(true)
    })
}

/// The Coordinator actor routes requests to the appropriate sub-actors.
pub struct CoordinatorActor {
    /// Sender for the chat actor.
    chat_tx: mpsc::Sender<ChatMessage>,
    /// Sender for the tools actor.
    tools_tx: mpsc::Sender<ToolsMessage>,
    /// Sender for the MCP client actor.
    mcp_client_tx: mpsc::Sender<McpClientMessage>,
    /// Sender for the LLM actor.
    llm_tx: mpsc::Sender<LlmMessage>,
    /// Sender for the system actor.
    system_tx: mpsc::Sender<SystemMessage>,
    /// Sender for the memory graph actor (knowledge graph + config storage).
    memory_graph_tx: mpsc::Sender<MemoryGraphMessage>,
    /// Sender for the project query actor (semantic project queries).
    project_query_tx: mpsc::Sender<ProjectQueryMessage>,
    /// Sender for the intent router actor (routes user queries to matched intents).
    intent_router_tx: mpsc::Sender<IntentRouterMessage>,
    /// Sender for the tool router actor (routes tool calls to appropriate backend).
    tool_router_tx: mpsc::Sender<ToolRouterMessage>,
    /// Sender for the plan orchestrator actor (creates and executes multi-step plans).
    plan_orchestrator_tx: mpsc::Sender<PlanOrchestratorMessage>,
    /// Transport sender for forwarding VSC tool calls / notifications to the extension.
    transport_tx: mpsc::Sender<TransportMessage>,
    /// One free-form AppSpec design session per project (created lazily).
    ///
    /// A plain map behind a `Mutex` because the handler that builds a session
    /// (`spec_design_tx`) takes `&self`; the mutex guards **one actor's own map**,
    /// not state shared with another task. (The `Arc` this used to carry was never
    /// cloned to another owner — the actor is the map's sole holder.)
    spec_design_sessions: Mutex<HashMap<String, mpsc::Sender<SpecDesignMessage>>>,
    /// App-only dispatch dependencies (typed senders + shared state), attached via
    /// `SetFfiDeps`. `None` in the standalone binary.
    ffi: Option<Box<CoordinatorFfiDeps>>,
    ffi_state: Option<Box<FfiSharedState>>,
    /// Where the UI's live activity lines go (model calls, compiles, tests), attached via
    /// `SetActivitySink`. `None` in the standalone binary — the trace still records them.
    activity_tx: Option<mpsc::Sender<BuildEventLogMessage>>,
    /// True while a `board/capture` conversation is open.
    ///
    /// The discipline spans turns: "Add board…" sends exactly "capture a board", the model asks
    /// which board, and the answer ("M5Stack Core S3") matches no intent pattern. A per-turn
    /// intent test would therefore drop the guidance and the narrowed tool surface exactly when
    /// the capture begins. Cleared when `platforms/reload` proves the entry landed, when another
    /// named intent claims a turn, or when the user cancels.
    capture_in_progress: bool,
    /// True while a `chip/capture` conversation is open.
    ///
    /// The sibling of `capture_in_progress`: that flag is the generic "a capture is open" gate,
    /// while this one says *which* capture, so the coordinator appends the right guidance
    /// (`chip_capture_guidance()` vs `board_capture_guidance()`) and ends on the right file — a chip
    /// write for a chip capture, a board write for a board capture.
    chip_capture_in_progress: bool,
    /// The capture's stages as the last round left them — the flow the sheet draws as a stepper.
    ///
    /// Held here rather than inside the tool loop because a capture **spans turns**: the model asks
    /// "which board?", the person answers, and the next turn's first round must still know the chip
    /// was already validated. A per-turn local would restart the stepper at every question the model
    /// asked, which is the one moment the person most wants to see where things stand.
    ///
    /// Opened with [`CaptureSnapshot::pending`] when a `board/capture` or `chip/capture` intent
    /// starts, moved by [`capture_snapshot`] on each round's results, and dropped with
    /// `capture_in_progress` when the capture completes, another intent claims the turn, or the
    /// person cancels — see [`crate::actors::capture_flow`].
    capture_snapshot: Option<crate::actors::capture_flow::CaptureSnapshot>,
    /// The `component/create` flow, when one is open — the sibling of `capture_in_progress` for the
    /// **component** authoring flow, and the reason it is not a `bool`: "Add component…" sends
    /// "create a component", the model asks what to build, and the answer names no intent pattern.
    /// The turn *after* the add is worse — "yes, write it" names no noun at all — so the flow carries
    /// the component the add reported, and the filling guidance states it back.
    ///
    /// Lives beside the capture flags because the chat fall-through that reads them is the loop that
    /// owns the completion check: the flow moves on tool results, not on `platforms/reload`. Cleared
    /// when the fill is kept, when another named intent claims a turn, or when the user cancels.
    component_flow: Option<ComponentFlow>,
    /// The `application/create` flow, when one is open — the sibling of [`ComponentFlow`] for the
    /// **application** authoring flow: "New application…" sends "create an application", the model
    /// asks what it should do, and the answer names no intent pattern. The flow remembers which of
    /// its two stages a continuation turn belongs to, and closes when a composition comes back.
    application_flow: Option<ApplicationFlow>,
}

impl CoordinatorActor {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        chat_tx: mpsc::Sender<ChatMessage>,
        tools_tx: mpsc::Sender<ToolsMessage>,
        mcp_client_tx: mpsc::Sender<McpClientMessage>,
        llm_tx: mpsc::Sender<LlmMessage>,
        system_tx: mpsc::Sender<SystemMessage>,
        memory_graph_tx: mpsc::Sender<MemoryGraphMessage>,
        project_query_tx: mpsc::Sender<ProjectQueryMessage>,
        intent_router_tx: mpsc::Sender<IntentRouterMessage>,
        tool_router_tx: mpsc::Sender<ToolRouterMessage>,
        plan_orchestrator_tx: mpsc::Sender<PlanOrchestratorMessage>,
        transport_tx: mpsc::Sender<TransportMessage>,
    ) -> Self {
        Self {
            chat_tx,
            tools_tx,
            mcp_client_tx,
            llm_tx,
            system_tx,
            memory_graph_tx,
            project_query_tx,
            intent_router_tx,
            tool_router_tx,
            plan_orchestrator_tx,
            transport_tx,
            spec_design_sessions: Mutex::new(HashMap::new()),
            ffi: None,
            ffi_state: None,
            activity_tx: None,
            capture_in_progress: false,
            chip_capture_in_progress: false,
            capture_snapshot: None,
            component_flow: None,
            application_flow: None,
        }
    }

    /// Current compiler/linter diagnostics for ONE file, rendered as
    /// `<path>:<line>:<col>: <message>` lines (severity error/warning only).
    async fn compile_diagnostics_for(&self, file: &str) -> Vec<String> {
        let mut out = Vec::new();
        for node in self.diagnostic_nodes().await {
            if node.get("file").and_then(|v| v.as_str()).unwrap_or("") != file {
                continue;
            }
            let sev = node.get("severity").and_then(|v| v.as_str()).unwrap_or("");
            if sev != "error" && sev != "warning" {
                continue;
            }
            let msg = node
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            if msg.is_empty() {
                continue;
            }
            let line = node.get("line").and_then(|v| v.as_u64());
            let col = node.get("column").and_then(|v| v.as_u64());
            out.push(match (line, col) {
                (Some(l), Some(c)) => format!("{file}:{l}:{c}: {msg}"),
                (Some(l), None) => format!("{file}:{l}: {msg}"),
                _ => format!("{file}: {msg}"),
            });
        }
        out
    }

    /// Compile-error fix proposal (file-by-file LLM flow): current diagnostics
    /// for ONE file -> whole-file rewrite prompt -> LLM -> strip fences ->
    /// structural syntax check (retry once) -> {status, path, proposed_content,
    /// errors} for Accept/Reject in the UI.
    ///
    /// NOTHING is written here — the caller reviews the proposal and writes it
    /// only on Accept, then rebuilds.
    async fn propose_compile_fix(&self, _root: &str, file: &str) -> serde_json::Value {
        self.propose_compile_fix_for(file, std::path::Path::new(file))
            .await
    }

    /// As [`Self::propose_compile_fix`], but with the on-disk path supplied
    /// separately.
    ///
    /// Compilers report paths relative to the directory the build ran in, so the
    /// autofix loop resolves the real file while the diagnostics stay keyed by the
    /// raw string the compiler printed.
    async fn propose_compile_fix_for(
        &self,
        file: &str,
        path: &std::path::Path,
    ) -> serde_json::Value {
        let lower = file.to_lowercase();
        let is_cpp = [".cpp", ".cc", ".cxx", ".c", ".hpp", ".h", ".hh"]
            .iter()
            .any(|ext| lower.ends_with(ext));
        if !is_cpp {
            return serde_json::json!({
                "status": "error",
                "error": format!("auto-fix is only available for C/C++ sources (got '{file}')")
            });
        }

        let errors = self.compile_diagnostics_for(file).await;
        if errors.is_empty() {
            return serde_json::json!({
                "status": "clean",
                "path": path.to_string_lossy()
            });
        }
        let content = match std::fs::read_to_string(path) {
            Ok(c) => c,
            Err(e) => {
                return serde_json::json!({
                    "status": "error",
                    "error": format!("cannot read {}: {e}", path.display())
                })
            }
        };

        let prompt = crate::build::generic_helpers::compile_fix_prompt(
            &path.to_string_lossy(),
            &content,
            &errors,
            &[],
        );
        // One shared LLM + structural-check path (see `llm_rewrite`).
        let (proposed, _syntax_ok, _usage) =
            match self.llm_rewrite(&path.to_string_lossy(), prompt).await {
                Ok(result) => result,
                Err(e) => return serde_json::json!({ "status": "error", "error": e }),
            };
        serde_json::json!({
            "status": "proposed",
            "path": path.to_string_lossy(),
            "proposed_content": proposed,
            "errors": errors,
        })
    }

    // MARK: - Activity log (what the UI scrolls while work is happening)

    /// One line for the UI's live activity log.
    ///
    /// Two sinks, deliberately. The trace (`target: "spire::activity"`) is what `tools/llm-tail.sh`
    /// and `spire-ui.log` show, so a run is diagnosable from the file alone; the build-event log is
    /// what the right pane streams, so the person watching sees the same timeline as it happens.
    ///
    /// The send is **non-blocking**: a full queue drops the line rather than stalling a rewrite,
    /// because this is a progress report and never a result. Nothing here decides anything — the
    /// report the RPC returns is still the only account of what was done.
    fn activity(
        &self,
        source: &str,
        phase: &str,
        level: &str,
        line: impl Into<String>,
        file: Option<&str>,
    ) {
        self.activity_with_capture(source, phase, level, line, file, None);
    }

    /// [`Self::activity`], plus the capture's flow when the line has one.
    ///
    /// The `capture` field rides **beside** the line on the same record rather than as a second
    /// event: one round, one record, and the reader (`CaptureProgressModel` on the Swift side)
    /// already filters this stream by source. The snapshot is a full picture of the flow — see
    /// [`crate::actors::capture_flow`] — so nothing on the reading side merges state.
    ///
    /// The trace line is unchanged: `spire-ui.log` and `tools/llm-tail.sh` read the same sentence
    /// they always did, and the stages are there when the event is.
    fn activity_with_capture(
        &self,
        source: &str,
        phase: &str,
        level: &str,
        line: impl Into<String>,
        file: Option<&str>,
        capture: Option<&CaptureSnapshot>,
    ) {
        let line = clip(&line.into(), 400);
        tracing::info!(
            target: "spire::activity",
            source,
            phase,
            level,
            file = file.unwrap_or(""),
            "{line}"
        );
        let Some(tx) = self.activity_tx.as_ref() else {
            return;
        };
        let mut event = serde_json::json!({
            "line": line,
            "level": level,
            "source": source,
            "phase": phase,
        });
        if let Some(file) = file {
            event["file"] = serde_json::json!(file);
        }
        if let Some(capture) = capture {
            event["capture"] = capture.to_json();
        }
        let _ = tx.try_send(BuildEventLogMessage::Record(event));
    }

    /// The closing line of a code-modify run: what was kept, what was reverted, how long it took.
    ///
    /// Composed from the report rather than from the loop's own log, so it cannot claim more than
    /// the run did — an `up_to_date` no-op and a rollback are different sentences, and a host-only
    /// verification says so instead of reading like a board test that passed.
    fn report_activity(
        &self,
        what: &str,
        report: &crate::build::modify_code::ModifyCodeReport,
        started: std::time::Instant,
    ) {
        let elapsed = elapsed_label(started);
        let (line, level) = if report.success {
            if report.up_to_date {
                (
                    format!("✓ {what}: already up to date · {elapsed}"),
                    "finished",
                )
            } else {
                let verified = match report.verified {
                    crate::build::modify_code::Verified::WithTarget => "build + host + board",
                    crate::build::modify_code::Verified::HostOnly => "build + host tests",
                };
                (
                    format!(
                        "✓ {what}: {} file(s) kept, verified against {verified} · {elapsed}",
                        report.files_changed.len()
                    ),
                    "finished",
                )
            }
        } else if let Some(error) = &report.error {
            (format!("✗ {what}: {error} · {elapsed}"), "error")
        } else {
            (
                format!(
                    "✗ {what}: {} file(s) rolled back, {} error(s) left · {elapsed}",
                    report.files_reverted.len(),
                    report.build_errors_after
                ),
                "error",
            )
        };
        self.activity("llm", "verify", level, line, None);
    }

    /// Ask the model for a WHOLE-FILE rewrite of `prompt`, then validate the
    /// result structurally: a tree-sitter parse of the C++ catches truncated or
    /// garbled output before it can ever be written, and one retry feeds the
    /// syntax errors back so the model can correct itself.
    ///
    /// Returns `(proposed_content, passed_structural_check)`. A `false` second
    /// element means the model produced something that does not parse — callers
    /// that write files autonomously must refuse it; the interactive review flow
    /// may still show it.
    ///
    /// `file` is a label, not a write: it names the file in the log and in the
    /// kept copy of a refused answer, so a rejection can be traced to what it was
    /// a rewrite *of*.
    /// A single LLM round-trip returning the stripped reply, without the whole-file
    /// syntax check `llm_rewrite` applies: a targeted edit's answer is a fragment, not a
    /// translation unit. `edit_and_render` validates it once spliced.
    async fn llm_fragment(&self, prompt: String) -> Result<(String, LlmUsage), String> {
        let llm_tx = self.llm_tx.clone();
        let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
        if llm_tx
            .send(crate::actors::LlmMessage::CompleteWithUsage {
                prompt,
                role: spire_core::subsystems::llm::llm::LlmModelRole::Coding,
                reply_to: reply_tx,
            })
            .await
            .is_err()
        {
            return Err("LLM actor unavailable".to_string());
        }
        let completion = match reply_rx.await {
            Ok(Ok(completion)) => completion,
            Ok(Err(e)) => return Err(e.to_string()),
            Err(e) => return Err(format!("LLM reply lost: {e}")),
        };
        let text = crate::build::generic_helpers::strip_code_block_as_file(&completion.text);
        Ok((text, completion.usage))
    }

    async fn llm_rewrite(
        &self,
        file: &str,
        mut prompt: String,
    ) -> Result<(String, bool, LlmUsage), String> {
        let llm_tx = self.llm_tx.clone();
        let mut proposed = String::new();
        for attempt in 0..2 {
            let started = std::time::Instant::now();
            let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
            if llm_tx
                .send(crate::actors::LlmMessage::CompleteWithUsage {
                    prompt: prompt.clone(),
                    role: spire_core::subsystems::llm::llm::LlmModelRole::Coding,
                    reply_to: reply_tx,
                })
                .await
                .is_err()
            {
                self.activity(
                    "llm",
                    "generate",
                    "error",
                    format!("✗ {}: the LLM actor is unavailable", path_label(file)),
                    Some(file),
                );
                return Err("LLM actor unavailable".to_string());
            }
            let completion = match reply_rx.await {
                Ok(Ok(completion)) => completion,
                Ok(Err(e)) => {
                    self.activity(
                        "llm",
                        "generate",
                        "error",
                        format!("✗ {}: {e} · {}", path_label(file), elapsed_label(started)),
                        Some(file),
                    );
                    return Err(e.to_string());
                }
                Err(e) => {
                    self.activity(
                        "llm",
                        "generate",
                        "error",
                        format!(
                            "✗ {}: the reply was lost ({e}) · {}",
                            path_label(file),
                            elapsed_label(started)
                        ),
                        Some(file),
                    );
                    return Err(format!("LLM reply lost: {e}"));
                }
            };
            proposed = crate::build::generic_helpers::strip_code_block_as_file(&completion.text);
            let check = crate::build::generic_helpers::cpp_syntax_check(&proposed);
            // The pair a watcher needs: which file, how big the answer, whether it can even be
            // written, and how long the model took. `attempt` is in the line because a retry is a
            // different request — the second answer is the one that gets written.
            self.activity(
                "llm",
                "generate",
                if check.ok { "info" } else { "warning" },
                format!(
                    "← {}: {} lines, parses {}, {} (attempt {})",
                    path_label(file),
                    proposed.lines().count(),
                    if check.ok { "✓" } else { "✗" },
                    elapsed_label(started),
                    attempt + 1
                ),
                Some(file),
            );
            if check.ok {
                return Ok((proposed, true, completion.usage));
            }
            // The refused answer is thrown away, so keep it: a byte count in the log cannot tell
            // "the model wrote garbage" from "the fence-stripper cut its answer in half", and this
            // is the only record of a rewrite that never reached the tree. The prompt is kept with
            // it, because a reply is only wrong relative to what it was asked. See
            // `keep_rejected_rewrite`.
            let kept = crate::build::generic_helpers::keep_rejected_rewrite(
                file,
                attempt,
                &prompt,
                &completion.text,
                &proposed,
                &check,
            );
            tracing::warn!(
                "[COORDINATOR] llm_rewrite {file} attempt {}: the rewrite failed the structural check ({} error(s), first: {}); kept {}",
                attempt + 1,
                check.errors.len(),
                check.errors
                    .first()
                    .map(|e| format!("line {} col {}: {}", e.line, e.col, e.kind))
                    .unwrap_or_else(|| "none reported".to_string()),
                kept.as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "nothing (could not be written)".to_string()),
            );
            // What to tell the model about the refusal — the whole sentence, not a clause, because
            // the three cases do not share one. A reply that never became a file is not a file with
            // an error in it: "line 10 col 1: ERROR" about a decoding loop asks the model to repair
            // a line that is already nonsense. An empty error list is spelled out for the same
            // reason — a live `sht20.hpp` rejection used to read "had C++ syntax errors: ."
            let hint = match (
                crate::build::generic_helpers::describe_collapse(&proposed),
                check.errors.is_empty(),
            ) {
                (Some(why), _) => format!(
                    "Your previous reply was not a file at all: {why}. That is a decoding loop, \
                     not an edit — begin again with the first line of the file, write every line \
                     on its own line, and return the complete file."
                ),
                (None, true) => String::from(
                    "Your previous attempt was refused: the reply could not be parsed as C++ at \
                     all. Return the complete corrected file again.",
                ),
                (None, false) => format!(
                    "Your previous attempt had C++ syntax errors: {}. Fix them and return the \
                     complete corrected file again.",
                    check
                        .errors
                        .iter()
                        .map(|e| format!("line {} col {}: {}", e.line, e.col, e.kind))
                        .collect::<Vec<_>>()
                        .join("; ")
                ),
            };
            prompt.push_str(&format!("\n\n{hint}"));
        }
        Ok((proposed, false, LlmUsage::default()))
    }

    /// Ask the model for text, with no structural assumption about the answer.
    ///
    /// `llm_rewrite` validates its reply as C++ — right for a file rewrite, wrong for
    /// anything else. A list of paths is not C++, so using it there meant the structural
    /// check *always* failed, which silently burned a retry and then handed back the
    /// **retry's** answer instead of the model's first one. The fake-endpoint test caught
    /// exactly that: the caller was reading the wrong reply.
    async fn llm_text(&self, prompt: String) -> Result<String, String> {
        let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
        if self
            .llm_tx
            .send(crate::actors::LlmMessage::Complete {
                prompt,
                role: spire_core::subsystems::llm::llm::LlmModelRole::Coding,
                reply_to: reply_tx,
            })
            .await
            .is_err()
        {
            return Err("LLM actor unavailable".to_string());
        }
        match reply_rx.await {
            Ok(Ok(text)) => Ok(crate::build::generic_helpers::strip_code_fences(&text)),
            Ok(Err(e)) => Err(e.to_string()),
            Err(e) => Err(format!("LLM reply lost: {e}")),
        }
    }

    /// Warning-fix proposal for the autonomous safe-warning phase.
    ///
    /// Writes nothing. Unlike the interactive flow this refuses a rewrite that
    /// failed the structural check, because the loop applies it unattended.
    async fn propose_warning_fix_for(
        &self,
        path: &std::path::Path,
        warnings: &[String],
    ) -> Option<(String, LlmUsage)> {
        let content = std::fs::read_to_string(path).ok()?;
        let prompt = crate::build::generic_helpers::warning_fix_prompt(
            &path.to_string_lossy(),
            &content,
            warnings,
        );
        let (proposed, syntax_ok, usage) = self
            .llm_rewrite(&path.to_string_lossy(), prompt)
            .await
            .ok()?;
        (syntax_ok && !proposed.trim().is_empty()).then_some((proposed, usage))
    }

    async fn propose_warning_edit_for(
        &self,
        path: &std::path::Path,
        line: u64,
        column: u64,
        node: &str,
        warning: &str,
    ) -> Option<(String, LlmUsage)> {
        let prompt = crate::build::generic_helpers::warning_edit_prompt(
            &path.to_string_lossy(),
            line,
            column,
            node,
            warning,
        );
        let (proposed, usage) = self.llm_fragment(prompt).await.ok()?;
        // A fix that *removes* the node comes back as an empty block — or, more often, as a
        // bare comment (`// dead`), which `is_code_free` reads as the same answer. Both are
        // the deletion the prompt asked for, not a failed call: `llm_fragment` errors on a
        // genuinely empty reply and on a truncated one, so an empty replacement here can only
        // be the model saying "nothing belongs at this node". Returning `None` (the old
        // behaviour) threw that away and sent the file down the whole-file rewrite; returning
        // the comment would splice prose into the source.
        if crate::build::generic_helpers::is_code_free(&proposed) {
            return Some((String::new(), usage));
        }
        Some((proposed, usage))
    }

    /// Every Diagnostic node currently recorded for the project.
    ///
    /// The memory graph is per-project, so no path filtering is needed here.
    async fn diagnostic_nodes(&self) -> Vec<spire_core::models::memory_graph::AttrNode> {
        let (deps, _ffi_state) = match self.ffi_deps() {
            Ok(d) => d,
            Err(_) => return Vec::new(),
        };
        let (t, r) = tokio::sync::oneshot::channel();
        let _ = deps
            .memory_graph_tx
            .clone()
            .send(MemoryGraphMessage::QueryAttrNodes {
                node_type: Some("Diagnostic".to_string()),
                subtype: None,
                name: None,
                limit: Some(4000),
                reply_to: t,
            })
            .await;
        match r.await {
            Ok(Ok(nodes)) => nodes,
            _ => Vec::new(),
        }
    }

    /// Project the graph's Diagnostic nodes onto the loop's raw view.
    async fn raw_diagnostics(&self) -> Vec<crate::build::autofix::RawDiagnostic> {
        self.diagnostic_nodes()
            .await
            .iter()
            .map(|n| crate::build::autofix::RawDiagnostic {
                build_type: n
                    .get("build_type")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                severity: n
                    .get("severity")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                file: n
                    .get("file")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                message: n
                    .get("message")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                line: n.get("line_number").and_then(|v| v.as_u64()),
                column: n.get("column").and_then(|v| v.as_u64()),
            })
            .collect()
    }

    /// Compile ERROR diagnostics from the **build** run, grouped by file — the
    /// error phase's input. The scoping policy lives in
    /// [`crate::build::autofix::build_errors_from`] so it is unit-tested.
    async fn build_error_diagnostics_by_file(&self) -> crate::build::autofix::ErrorsByFile {
        crate::build::autofix::build_errors_from(&self.raw_diagnostics().await)
    }

    /// WARNING diagnostics grouped by file — the safe-warning phase's input.
    async fn warning_diagnostics_by_file(&self) -> crate::build::autofix::WarningsByFile {
        crate::build::autofix::warnings_from(&self.raw_diagnostics().await)
    }

    /// Analyzer warnings currently recorded (reported, never auto-rewritten).
    async fn warning_count(&self) -> usize {
        self.diagnostic_nodes()
            .await
            .iter()
            .filter(|n| n.get("severity").and_then(|v| v.as_str()) == Some("warning"))
            .count()
    }

    /// Invoke an in-process build tool through the ToolRouter (the same path the
    /// `tools/call` RPC uses).
    async fn call_tool_json(&self, tool: &str, args: serde_json::Value) -> serde_json::Value {
        let (tx, rx) = tokio::sync::oneshot::channel();
        if self
            .tool_router_tx
            .send(ToolRouterMessage::CallTool {
                tool_name: tool.to_string(),
                args,
                reply_to: tx,
            })
            .await
            .is_err()
        {
            return serde_json::json!({ "error": "ToolRouter actor not available" });
        }
        match rx.await {
            Ok(Ok(res)) => res,
            Ok(Err(e)) => serde_json::json!({ "error": e }),
            Err(_) => serde_json::json!({ "error": "ToolRouter actor response error" }),
        }
    }

    /// `build/autofix` — the autonomous **Fix & Verify** loop: compile, ask the
    /// model for a fix per error file, apply it, rebuild, keep what helped and
    /// roll back what did not, until the project compiles or the cap is hit.
    ///
    /// Handled here rather than by the build manager because it needs the LLM
    /// actor (which the build manager does not own). Nothing is written until a
    /// compile error actually exists, and every write is compile-verified and
    /// reversible, so this is safe to run unattended.
    async fn handle_build_autofix(&self, args: &serde_json::Value) -> serde_json::Value {
        let path = args
            .get("path")
            .or_else(|| args.get("root"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if path.is_empty() {
            return serde_json::json!({ "error": "build/autofix needs a project path" });
        }
        let max_rounds = args
            .get("maxRounds")
            .and_then(|v| v.as_u64())
            .unwrap_or(5)
            .clamp(1, 10) as usize;

        // The UI passes the selected subproject's path; the build directories
        // (and therefore the relative compiler paths) live at the project root.
        let project_root = crate::build::autofix::find_project_root(std::path::Path::new(path));
        let bases = crate::build::autofix::diagnostic_bases(&project_root);

        let target = args
            .get("target")
            .and_then(|v| v.as_str())
            .filter(|t| !t.is_empty())
            .map(|s| s.to_string());
        // A run can arrive with no platform selected. Resolve one, or refuse with
        // something actionable: without it `build` compiles whichever build
        // directory discovery returns first, which may be a different target — the
        // loop would then be "fixing" the wrong platform.
        let platform = match crate::build::autofix::resolve_platform(
            &project_root,
            args.get("platform").and_then(|v| v.as_str()),
            target.as_deref(),
        ) {
            Ok(platform) => platform,
            Err(reason) => {
                tracing::warn!("[COORDINATOR] build/autofix refused: {reason}");
                return serde_json::json!({
                    "success": false,
                    "error": reason,
                    "output": format!("Fix & Verify: {reason}"),
                });
            }
        };

        let driver = CoordinatorAutofix {
            coord: self,
            path: path.to_string(),
            platform: platform.clone(),
            target: target.clone(),
            last_build_ok: std::sync::Mutex::new(None),
        };

        tracing::info!(
            "[COORDINATOR] build/autofix: path={path} root={} platform={:?} rounds<={max_rounds}",
            project_root.display(),
            platform
        );
        // The run is announced once, so every line that follows belongs to something the pane can
        // name — the loop's own emissions are per compile, per proposal, per rebuild.
        let started = std::time::Instant::now();
        self.activity(
            "llm",
            "verify",
            "info",
            format!("Fix & Verify: {platform:?} · up to {max_rounds} round(s)"),
            None,
        );

        // Compile FIRST so the loop acts on the CURRENT errors rather than on
        // whatever the previous build happened to leave in the graph. If the build
        // cannot even start, stop before spending a single model call.
        let built = self
            .call_tool_json("build_build", driver.build_args())
            .await;
        if let Some(err) = built.get("error").and_then(|v| v.as_str()) {
            return serde_json::json!({
                "success": false,
                "error": err,
                "output": format!("Fix & Verify: the build could not run ({err}); nothing was changed."),
            });
        }
        // A build that ran and failed is the ordinary case this loop exists for, so it is recorded
        // rather than refused — but it is recorded, because `errors()` cannot tell it from a clean
        // compile when the failure named no file.
        driver.note_build(&built);

        let mut report = crate::build::autofix::run_autofix(&driver, &bases, max_rounds).await;
        report.platform = platform;
        // The loop's verdict on diagnostics, and the build's own exit, are two claims; a run is
        // successful only when both hold. Zero errors with a failed build is not a clean tree — it
        // is a build that never reached the code, which is exactly the case this line exists for.
        let build_ok = driver.last_build_ok();
        report.success = report.success && build_ok != Some(false);
        report.build_ok = build_ok;

        // The loop's own verdict, in one line: the pane saw every round, and this is what they
        // added up to. Three outcomes, not two — a build that never completed is neither a clean
        // tree nor a tree whose errors remain, and saying "0 error(s) remain" about it was the lie.
        let (closing, level) = if report.success {
            (
                format!(
                    "✓ Fix & Verify: compiles — {} file(s) fixed · {}",
                    report.files_fixed.len(),
                    elapsed_label(started)
                ),
                "finished",
            )
        } else if report.errors_after == 0 {
            (
                format!(
                    "✗ Fix & Verify: the build did not complete — nothing to fix · {}",
                    elapsed_label(started)
                ),
                "error",
            )
        } else {
            (
                format!(
                    "✗ Fix & Verify: {} error(s) remain (from {}) · {}",
                    report.errors_after,
                    report.errors_before,
                    elapsed_label(started)
                ),
                "error",
            )
        };
        self.activity("build", "verify", level, closing, None);

        // Name the artifact a successful build actually wrote. ESP-IDF puts `<project>.bin`
        // (and `.elf`) in `build/`; a host CMake executable has no extension and is not named.
        // Discover it rather than guess `build-<platform>/<target>`: the guess named a file no
        // CMake or IDF build writes.
        if report.success {
            report.artifact = crate::build::autofix::built_artifact(
                &project_root,
                report.platform.as_deref().unwrap_or_default(),
            )
            .map(|path| path.to_string_lossy().to_string());
        }
        tracing::info!(
            "[COORDINATOR] build/autofix done: success={} build_ok={:?} rounds={} fixed={} reverted={} errors {}→{}",
            report.success,
            report.build_ok,
            report.rounds,
            report.files_fixed.len(),
            report.files_reverted.len(),
            report.errors_before,
            report.errors_after
        );

        let mut value = serde_json::to_value(&report).unwrap_or_else(|_| serde_json::json!({}));
        if let serde_json::Value::Object(ref mut m) = value {
            m.insert("output".to_string(), serde_json::json!(report.summary()));
            m.insert(
                "command".to_string(),
                serde_json::json!("build + LLM fix loop"),
            );
        }
        value
    }

    /// Send a tool event notification to the extension via the transport actor.
    async fn send_tool_event(&self, event: &str, payload: &serde_json::Value) {
        let _ = self
            .transport_tx
            .send(TransportMessage::SendNotification {
                method: format!("event/tool/{}", event),
                params: payload.clone(),
            })
            .await;
    }

    /// Call a VS Code extension tool via the TransportActor.
    async fn call_extension_tool(
        &self,
        tool_name: &str,
        args: &serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.transport_tx
            .send(TransportMessage::CallExtension {
                method: tool_name.to_string(),
                params: args.clone(),
                reply_to: tx,
            })
            .await
            .map_err(|e| format!("Transport send error: {}", e))?;

        rx.await
            .map_err(|e| format!("Transport response error: {}", e))?
    }
}

/// **What a gate refusal is**, in the two structures the composition leg can answer in — which go over the
/// wire as one structure and must not be confused here.
///
/// `NotAnApplication` is a tree that is not this design's application: no root to build, no
/// `composition.spire`, or a design that does not hold together. Nothing inside the tree can be
/// rewritten to make it one — the answer is in the request or in the design, not in a file.
///
/// `Gaps` is the application, with the facts that disagree with its composition. Each of those is a file
/// and a line, and rewriting the file a gap names is exactly what clears it — so this carries the root
/// the gaps are relative to, rather than making the leg that repairs them read the tree again to learn
/// what it was just told.
#[derive(Debug)]
enum CompositionRefusal {
    /// Not this design's application. Carries the answer as it goes over the wire.
    NotAnApplication(serde_json::Value),
    /// The application, and the gaps that disagree with its composition.
    Gaps {
        root: std::path::PathBuf,
        gaps: Vec<String>,
    },
}

impl CompositionRefusal {
    /// The answer on the wire: **one structure**, whatever the gate decided, because a caller reading `phase`
    /// must not have to know which of the two it got (see [`CoordinatorActor::composition_build_gate`]).
    ///
    /// Used by the tests that read a refusal, and by nothing else: the door itself always has a repair to
    /// report beside the gaps, so it builds the answer with
    /// [`CompositionRefill::attach`](CompositionRefill) instead.
    #[cfg(test)]
    fn into_answer(self) -> serde_json::Value {
        match self {
            Self::NotAnApplication(answer) => answer,
            Self::Gaps { gaps, .. } => CoordinatorActor::gaps_refusal(gaps),
        }
    }
}

/// What a build of a composition gets once the gate has opened: the three things the legs below need, and
/// **what the gap repair did** when it ran (absent when it did not).
struct OpenedComposition {
    root: std::path::PathBuf,
    spec: crate::build::application_spec::ApplicationSpec,
    gaps: Vec<String>,
    refill: Option<serde_json::Value>,
}

/// **What the gap leg did**, accumulated across rounds and reported in one field on whichever answer the
/// call earns — the build's, or the refusal's.
///
/// A model rewrote files inside a door the caller asked to *build*; the caller is told so in the answer it
/// already decodes rather than in a log line it may never read.
#[derive(Debug, Default)]
struct CompositionRefill {
    /// Rounds that reached a model. Zero means the repair never ran, which is when the field is absent.
    rounds: usize,
    /// The gaps the first round was handed — the "from" of the only number that says whether the repair
    /// helped.
    gaps_before: usize,
    /// Files this repair wrote and **left in place**, relative to the project root. A file whose round was
    /// put back is in `reverted` and not here: the two lists are read as "what changed" and "what was
    /// changed back", so a path must not be in both.
    rewritten: Vec<String>,
    /// Files put back because their round did not make the tree strictly nearer its design.
    reverted: Vec<String>,
    /// The files whose rewrite was refused, each with the reason — a proposal that did not parse, a file
    /// that could not be read or written, an answer that changed nothing.
    refused: Vec<serde_json::Value>,
    /// The gaps no file of the model's answers: a locked file's, or one that names no file at all.
    unrepaired: Vec<String>,
}

impl CompositionRefill {
    /// The wire structure, or `None` when no round ran — an absent field rather than a report of a repair
    /// that never happened.
    fn answer(&self, gaps_now: usize) -> Option<serde_json::Value> {
        if self.rounds == 0 {
            return None;
        }
        Some(serde_json::json!({
            "rounds": self.rounds,
            "gapsBefore": self.gaps_before,
            "gapsAfter": gaps_now,
            "rewritten": self.rewritten,
            "reverted": self.reverted,
            "refused": self.refused,
            "unrepaired": self.unrepaired,
        }))
    }

    /// The same answer attached to a refusal, built in one place so the refusal and the build's answer
    /// cannot report the repair differently.
    fn attach(&self, mut answer: serde_json::Value, gaps_now: usize) -> serde_json::Value {
        if let Some(refill) = self.answer(gaps_now) {
            answer["refill"] = refill;
        }
        answer
    }

    /// Record a gap no rewrite answers, once — a gap that survives a round is reported in every round it
    /// survived, and the list is read as a set.
    fn note_unrepaired(&mut self, gap: &str) {
        if !self.unrepaired.iter().any(|known| known == gap) {
            self.unrepaired.push(gap.to_string());
        }
    }

    /// Record a file this repair wrote, once. A second round on the same file is the same file **changed**,
    /// and `rewritten` is read as the set of what is different now — a path repeated per round would make
    /// the caller count rounds rather than files.
    fn note_rewritten(&mut self, path: &str) {
        if !self.rewritten.iter().any(|known| known == path) {
            self.rewritten.push(path.to_string());
        }
    }
}

/// Bridges the actor-free autofix loop ([`crate::build::autofix`]) to the real
/// LLM and build actors.
struct CoordinatorAutofix<'a> {
    coord: &'a CoordinatorActor,
    /// Path to build, exactly as the UI sent it (may be a subproject).
    path: String,
    platform: Option<String>,
    target: Option<String>,
    /// The exit of the last `build_build` this loop ran, `None` before the first one.
    ///
    /// Kept because [`crate::build::autofix`]'s `errors()` answers "which diagnostics did the
    /// compiler leave", and a build that never reached a source file leaves none: the loop's own
    /// verdict (`errors_after == 0`) is true for "compiled clean" **and** for "never compiled".
    /// The process's exit is the other half, recorded here because this is the only place that sees
    /// the build manager's answer — `rebuild()` threw it away.
    last_build_ok: std::sync::Mutex<Option<bool>>,
}

impl CoordinatorAutofix<'_> {
    fn build_args(&self) -> serde_json::Value {
        let mut args = serde_json::json!({ "path": self.path });
        if let Some(platform) = &self.platform {
            args["platform"] = serde_json::json!(platform);
        }
        if let Some(target) = &self.target {
            args["target"] = serde_json::json!(target);
        }
        args
    }

    /// Record what the build manager answered, so the loop can tell a clean compile from a build
    /// that never got far enough to produce a diagnostic. `None` — an answer carrying no `success` —
    /// leaves the verdict to the diagnostics alone, which is the behaviour this replaces.
    fn note_build(&self, answer: &serde_json::Value) {
        let ok = answer.get("success").and_then(|v| v.as_bool());
        *self
            .last_build_ok
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = ok;
    }

    /// The exit of the last build this loop ran, `None` when no answer reported one.
    fn last_build_ok(&self) -> Option<bool> {
        *self
            .last_build_ok
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

#[async_trait]
impl crate::build::autofix::AutofixDriver for CoordinatorAutofix<'_> {
    async fn errors(&self) -> crate::build::autofix::ErrorsByFile {
        self.coord.build_error_diagnostics_by_file().await
    }

    /// The exit of the build this loop last ran — the authority a clean compile has over any stale
    /// error nodes the graph still carries. The coordinator notes the compile it runs before the loop
    /// starts (`note_build`) ahead of the loop's first `errors()` read, so by the time the loop asks,
    /// this is the current run's exit.
    fn build_ok(&self) -> Option<bool> {
        self.last_build_ok()
    }

    async fn propose(&self, file: &str, path: &std::path::Path) -> Option<String> {
        // Read-only: the loop decides whether the rewrite is written.
        self.coord.activity(
            "llm",
            "generate",
            "info",
            format!("Fixing {}…", path_label(file)),
            Some(file),
        );
        let proposal = self.coord.propose_compile_fix_for(file, path).await;
        if proposal.get("status").and_then(|v| v.as_str()) != Some("proposed") {
            return None;
        }
        proposal
            .get("proposed_content")
            .and_then(|v| v.as_str())
            .filter(|c| !c.trim().is_empty())
            .map(|c| c.to_string())
    }

    async fn warnings(&self) -> crate::build::autofix::WarningsByFile {
        self.coord.warning_diagnostics_by_file().await
    }

    async fn rebuild(&self) -> crate::build::autofix::ErrorsByFile {
        let started = std::time::Instant::now();
        self.coord.activity(
            "build",
            "compile",
            "info",
            "Rebuilding after the fix…",
            None,
        );
        let rebuilt = self
            .coord
            .call_tool_json("build_build", self.build_args())
            .await;
        // The rebuild's own exit, not only the diagnostics it left: this answer decides whether the
        // loop may call the tree compiled, and a rebuild that fails before it reads a file reports
        // no error for `errors()` to find.
        self.note_build(&rebuilt);
        // A rebuild that exited clean has no compile errors, whatever an older run left in the graph.
        let errors = crate::build::autofix::errors_matching_build(
            self.last_build_ok(),
            self.coord.build_error_diagnostics_by_file().await,
        );
        let total: usize = errors.values().map(|v| v.len()).sum();
        if total == 0 {
            self.coord.activity(
                "build",
                "compile",
                "finished",
                format!("✓ Rebuild clean · {}", elapsed_label(started)),
                None,
            );
        } else {
            self.coord.activity(
                "build",
                "compile",
                "error",
                format!(
                    "✗ Rebuild: {total} error(s) in {} file(s) · {}",
                    errors.len(),
                    elapsed_label(started)
                ),
                None,
            );
        }
        errors
    }

    async fn propose_warning_fix(
        &self,
        _file: &str,
        path: &std::path::Path,
        warnings: &[String],
    ) -> Option<(String, LlmUsage)> {
        // Only ever called for warnings classified as safe.
        self.coord.propose_warning_fix_for(path, warnings).await
    }

    async fn propose_warning_edit(
        &self,
        _file: &str,
        path: &std::path::Path,
        line: u64,
        column: u64,
        node: &str,
        warning: &str,
    ) -> Option<(String, LlmUsage)> {
        self.coord
            .propose_warning_edit_for(path, line, column, node, warning)
            .await
    }

    async fn lint(&self) -> usize {
        let _ = self
            .coord
            .call_tool_json("build_lint", self.build_args())
            .await;
        self.coord.warning_count().await
    }
}

impl CoordinatorActor {
    /// Whether the board's MCP server is currently connected — the same signal the
    /// device card reads (the `Connect` button's result), rather than a new probe.
    async fn device_online(&self, platform_id: &str) -> bool {
        let wanted = format!("device-{platform_id}");
        let (tx, rx) = tokio::sync::oneshot::channel();
        if self
            .mcp_client_tx
            .send(McpClientMessage::GetServerDetails { reply_to: tx })
            .await
            .is_err()
        {
            return false;
        }
        rx.await.unwrap_or_default().into_iter().any(|detail| {
            detail.name == wanted
                && detail
                    .properties
                    .get("status")
                    .and_then(|status| status.as_str())
                    == Some("online")
        })
    }

    /// `modify/code` — change existing code from the user's own words.
    ///
    /// The plan is proposed by the model (which files, then a rewrite for each) and
    /// applied and verified by the spine: the project must still build, and the tests
    /// that can run must still pass, or the whole plan is rolled back byte-for-byte.
    /// Target tests run only when a board is connected, and the report says which layer
    /// verification reached.
    async fn handle_modify_code(&self, args: &serde_json::Value) -> serde_json::Value {
        let path = args
            .get("path")
            .or_else(|| args.get("root"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let prompt = args
            .get("prompt")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if path.is_empty() || prompt.is_empty() {
            return serde_json::json!({
                "success": false,
                "error": "modify/code needs 'path' and 'prompt'",
                "output": "Modify: needs a project path and a prompt; nothing was changed.",
            });
        }

        let project_root = crate::build::autofix::find_project_root(std::path::Path::new(path));
        let target = args
            .get("target")
            .and_then(|v| v.as_str())
            .filter(|t| !t.is_empty())
            .map(|s| s.to_string());
        // Same rule as Fix & Verify: without a resolved platform the build could compile
        // a different target, and the change would be "verified" against the wrong one.
        let platform = match crate::build::autofix::resolve_platform(
            &project_root,
            args.get("platform").and_then(|v| v.as_str()),
            target.as_deref(),
        ) {
            Ok(platform) => platform,
            Err(reason) => {
                return serde_json::json!({
                    "success": false,
                    "error": reason,
                    "output": format!("Modify: {reason}"),
                })
            }
        };

        // What the model may consider. When the caller names no scope, the project's own
        // sources are offered — bounded, because this is a prompt and not an index.
        let scope: Vec<std::path::PathBuf> = match args.get("scope").and_then(|v| v.as_array()) {
            Some(list) => list
                .iter()
                .filter_map(|v| v.as_str())
                .map(std::path::PathBuf::from)
                .collect(),
            None => source_files(&project_root, 120),
        };
        if scope.is_empty() {
            return serde_json::json!({
                "success": false,
                "error": "no source files to consider",
                "output": "Modify: found no source files to change; nothing was written.",
            });
        }

        tracing::info!(
            "[COORDINATOR] modify/code: root={} platform={platform:?} files={}",
            project_root.display(),
            scope.len()
        );

        let backend = CoordinatorCodeModify {
            coord: self,
            path: path.to_string(),
            platform,
            target,
        };
        // What was asked, in one line: the report below says what happened, and this is the only
        // record in the pane of *why*.
        let started = std::time::Instant::now();
        self.activity(
            "llm",
            "plan",
            "info",
            format!("Edit: {}", short_for_log(&prompt, 160)),
            None,
        );
        // One round: a plan is a single intent, applied or rolled back as a whole.
        let report = crate::build::modify_code::run_code_modify(&backend, &prompt, &scope, 1).await;
        self.report_activity("Edit", &report, started);

        serde_json::json!({
            "success": report.success,
            "verified": format!("{:?}", report.verified),
            "files_changed": report.files_changed,
            "files_reverted": report.files_reverted,
            "files_skipped": report.files_skipped,
            "up_to_date": report.up_to_date,
            "caveats": report.caveats,
            "output": report.summary(),
        })
    }

    /// The two-step rewrite that `modify/code` and `idf_component_edit` share: settle which files
    /// the request touches, then rewrite each one whole.
    ///
    /// Shared rather than written twice because every interesting part of it is a *detail* — the
    /// answer is filtered to the scope (the model chooses from what it was given, it does not get to
    /// name a path of its own), and a rewrite that does not parse is skipped rather than written. A
    /// second copy of this is a second place for those two to be forgotten.
    ///
    /// `whole_scope` is the one thing that differs. A free-text change lets the model choose, because
    /// its instruction may touch one file of many. A component edit sets it, rewriting its entire
    /// scope — a subset of a component's interdependent files cannot agree with itself.
    async fn plan_rewrites(
        &self,
        request: &str,
        scope: &[std::path::PathBuf],
        whole_scope: bool,
    ) -> Result<Option<Vec<crate::build::modify_code::PlannedChange>>, String> {
        let candidates: Vec<String> = scope
            .iter()
            .map(|p| p.to_string_lossy().to_string())
            .collect();
        if candidates.is_empty() {
            return Ok(None);
        }

        // 1. Which files? A plain list keeps the reply small, and the answer is filtered to the scope.
        //    `llm_text`, not `llm_rewrite`: this answer is a list of paths, and checking it as C++ made
        //    every reply fail the structural check. A component edit does not ask at all — its scope
        //    is the answer — see `files_to_rewrite`.
        let reply = if whole_scope {
            self.activity(
                "llm",
                "plan",
                "info",
                format!("Whole scope: {} file(s) to rewrite", candidates.len()),
                None,
            );
            String::new()
        } else {
            self.activity(
                "llm",
                "plan",
                "info",
                format!("Choosing files from {} candidate(s)…", candidates.len()),
                None,
            );
            let listing = crate::build::generic_helpers::modify_scope_prompt(&candidates, request);
            match self.llm_text(listing).await {
                Ok(reply) => reply,
                Err(e) => {
                    // The model was never asked, so this is a transport failure, not an answer.
                    tracing::warn!(
                        "[COORDINATOR] plan_rewrites: asking which files to change failed: {e}"
                    );
                    self.activity(
                        "llm",
                        "plan",
                        "error",
                        format!("✗ Choosing files failed: {e}"),
                        None,
                    );
                    return Err(e);
                }
            }
        };
        let wanted = crate::build::modify_code::files_to_rewrite(scope, &reply, whole_scope);
        if wanted.is_empty() {
            self.activity(
                "llm",
                "plan",
                "warning",
                "→ no file in scope matched the request",
                None,
            );
            return Ok(None);
        }
        self.activity(
            "llm",
            "plan",
            "info",
            format!(
                "→ {} of {} file(s): {}",
                wanted.len(),
                candidates.len(),
                wanted
                    .iter()
                    .map(|p| path_label(&p.to_string_lossy()))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            None,
        );

        // 2. Rewrite each through the same single-file path — and the same structural check — the
        //    compile-fix loop already trusts. A file whose rewrite does not parse is skipped, never
        //    written: this runs unattended.
        //
        //    The header is written **first**, because in C++ it is the contract the source and the
        //    test are written against; `sort_by_key` is stable, so everything else keeps the order
        //    the model chose. Each later file is then shown the rewrites already planned (see
        //    `plan_context`), so the set is written against ONE contract instead of three. Rewritten
        //    blind of each other they agreed only by luck — often enough not at all, which is what
        //    rolled the whole plan back with a compile error in the file that came second.
        let mut wanted = wanted;
        wanted.sort_by_key(|p| {
            !matches!(
                p.extension().and_then(|e| e.to_str()),
                Some("h" | "hpp" | "hh" | "hxx" | "h++")
            )
        });
        // What the rewrites are, as the two different things they are: the ones that will be
        // **written**, and the contract every file after them is written against. A rewrite that
        // comes back byte-identical to the file is the model's own way of saying the file already
        // says what was asked — recorded rather than dropped, so an edit that finds nothing to do
        // reports as up to date instead of as the failure an empty plan otherwise is — and it stays
        // in the contract, because a header nobody had to change is still the header the source
        // beside it must name its members from. See `PlanDraft`.
        let mut draft = crate::build::modify_code::PlanDraft::new();
        // The first rewrite that could not be *asked for* — the endpoint unreachable or the request
        // refused. Kept so the failure can be reported as what it was: the model never answered.
        let mut first_error: Option<String> = None;
        for path in wanted {
            let Ok(current) = std::fs::read_to_string(&path) else {
                continue;
            };
            let file = path.to_string_lossy().to_string();
            let context = draft.context(request);
            let file_prompt =
                crate::build::generic_helpers::modify_code_prompt(&file, &current, &context);
            self.activity(
                "llm",
                "generate",
                "info",
                format!("Writing {}…", path_label(&file)),
                Some(&file),
            );
            let (proposed, syntax_ok, _usage) = match self.llm_rewrite(&file, file_prompt).await {
                Ok(rewrite) => rewrite,
                Err(e) => {
                    // No line here: `llm_rewrite` already logged this failure, with its elapsed
                    // time, as the last line about this file. Repeating it would read as two
                    // separate problems in a pane whose whole point is that each line is one
                    // moment. The error is still kept, so the run's closing line can say the
                    // model was never reached.
                    tracing::warn!("[COORDINATOR] plan_rewrites: rewriting {file} failed: {e}");
                    first_error.get_or_insert(e);
                    continue;
                }
            };
            // Tie the model's answer to the file it was for: the LLM actor logs the reply's length,
            // but not which file it belongs to, and a silently rejected rewrite is invisible without
            // the pair.
            tracing::info!(
                "[COORDINATOR] plan_rewrites: {file}: the rewrite came back {} bytes (parses: {syntax_ok})",
                proposed.len()
            );
            if !syntax_ok || proposed.trim().is_empty() {
                let why = if proposed.trim().is_empty() {
                    "the reply carried no code"
                } else {
                    "the rewrite did not parse"
                };
                tracing::warn!("[COORDINATOR] plan_rewrites: skipping {file}: {why}");
                self.activity(
                    "llm",
                    "generate",
                    "warning",
                    format!("⚠ {} skipped: {why}", path_label(&file)),
                    Some(&file),
                );
                continue;
            }
            // Recorded **before** the branch, not after it: an unchanged rewrite is not a write, but
            // it is still the contract the files after it are written against. A component edit
            // writes its header first for exactly this reason, and an edit whose header is already
            // right used to hand the source no statement of that header at all.
            if !draft.record(&file, &current, &proposed) {
                tracing::info!("[COORDINATOR] plan_rewrites: {file}: already says what was asked");
                self.activity(
                    "llm",
                    "generate",
                    "info",
                    format!("= {}: already says what was asked", path_label(&file)),
                    Some(&file),
                );
                continue;
            }
        }
        // Three outcomes, reported differently by `run_code_modify`: `Ok(Some(vec![]))` is a no-op
        // ("already up to date"), `Ok(None)` is "answered, but nothing usable", and `Err` is "could
        // not be asked at all". An error outranks a partial match: with nothing planned, claiming
        // the request is already in effect would hide the file that was never rewritten. See
        // `CodeModifyBackend::plan`.
        if draft.is_empty() {
            if let Some(e) = first_error {
                return Err(e);
            }
            if !draft.recorded_any() {
                return Ok(None);
            }
        }
        Ok(Some(draft.into_changes()))
    }

    /// `idf_component_edit` — write or change one component of a library, or one **unit** of an
    /// application.
    ///
    /// The spine is `modify/code`'s; what differs is the **gate**. A component is accepted when its own
    /// host test compiles and passes, which needs no board, no chip and no IDF — so a protocol can be
    /// written and checked in seconds rather than in the minutes an `idf.py build` takes. That gate is the
    /// same for every kind, which is why one path serves them: a driver's host test stands a fake bus in
    /// for the device that is not there, and a **unit** of an application — an actor or a stage — is
    /// compiled against the framework and the fakes its own test build already names. What the model is
    /// *given* is where the kinds part: a driver is written from a datasheet, a unit from the reviewed
    /// design the application carries (`component_edit_request` takes the branch). The chip build is the
    /// second, *optional* gate: it catches what a host test cannot (a wrong `REQUIRES`, a link error
    /// against the real IDF driver) and runs only when the caller names a chip. When it does not run, the
    /// report says so rather than implying the code was checked against one.
    async fn handle_idf_component_edit(&self, args: &serde_json::Value) -> serde_json::Value {
        // The component library is the default home. The **Add component…** chat flow never sends a
        // `root` — the model is not told a machine path — so an omitted root means the vendored
        // library. The Components sheet and a unit edit both pass their project's root explicitly,
        // so this default only fills in for a caller that names no home.
        let root = args
            .get("root")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| crate::library::library_root().display().to_string());
        let name = args
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let instruction = args
            .get("instruction")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if name.is_empty() {
            return serde_json::json!({
                "success": false,
                "error": "idf_component_edit needs 'name' (the component or unit)",
            });
        }
        let root = std::path::PathBuf::from(root);

        // Announced **before** the spec and the gate, so a refusal shows in the pane as a refusal
        // rather than as silence — the run exists from the caller's point of view either way.
        let started = std::time::Instant::now();
        let asked_for = if instruction.trim().is_empty() {
            "edit from its own spec".to_string()
        } else {
            short_for_log(&instruction, 160)
        };
        self.activity(
            "llm",
            "plan",
            "info",
            format!("Component {name}: {asked_for}"),
            None,
        );

        // The **framework** is not a component to fill: it arrives complete, and it has no spec to
        // read or decide. Refused here, before the backfill, so an edit that cannot happen writes
        // nothing on its way to being refused.
        if crate::build::idf_projects::is_framework_component(&name) {
            self.activity(
                "llm",
                "plan",
                "error",
                format!("✗ {name}: the framework is not a component to edit"),
                None,
            );
            return serde_json::json!({
                "success": false,
                "error": crate::build::idf_projects::framework_edit_refusal(&name),
            });
        }

        // ── The library this unit is written against ──
        //
        // A **unit** — an actor, a stage — is not written from a datasheet: it is written from the
        // design, and it is **compiled against the library**. Its header includes a component's
        // header, and its own host test is built beside that component's seam. So an unfinished
        // library component does not surface as a compiler error naming a file: a missing include
        // fails the configure, a missing seam fails the link, and a test with no `CMakeLists.txt` is
        // no test at all — none of the three is a `path:line:col: error`, so the modify spine counts
        // none of them and the run reports "the host test did not build, and no compiler error named
        // a file" after writing every file and rolling it back.
        //
        // Asked here instead, from the manifest and the tree, before a spec is backfilled and before
        // there is a prompt: the refusal names the component and the file it is missing, and this
        // path writes nothing on its way to being refused.
        if matches!(
            crate::build::idf_projects::component_kind(&root, &name),
            Some(
                crate::build::idf_projects::ComponentKind::Actor
                    | crate::build::idf_projects::ComponentKind::Stage
            )
        ) {
            let ident = crate::build::idf_projects::ident_of(&name);
            match crate::build::idf_projects::read_application(&root) {
                // No design to be written from: `unit_edit_request` refuses that by name and says
                // more about it than this could, so it is left to say it.
                Ok(None) => {}
                Err(e) => return serde_json::json!({ "success": false, "error": e }),
                Ok(Some(design)) => {
                    // **The library the application is built against**, read from its own
                    // `CMakeLists.txt` — the same `set(SPIRE_LIBRARY_DIR …)` line cmake resolves, so
                    // the gate asks about the tree the build will use rather than the one this binary
                    // happens to ship. The bundled library is the fallback for a tree that names none,
                    // which is an application scaffolded without one.
                    let library = crate::build::idf_projects::library_dir_of(&root)
                        .unwrap_or_else(crate::library::library_root);
                    let gaps = design
                        .units
                        .iter()
                        .find(|unit| unit.id == ident)
                        .map(|unit| {
                            crate::subsystems::project::component_readiness::unit_gaps(
                                &design, unit, &library,
                            )
                        })
                        .unwrap_or_default();
                    if !gaps.is_empty() {
                        let named_parts: Vec<&str> =
                            gaps.iter().map(|gap| gap.component.as_str()).collect();
                        self.activity(
                            "llm",
                            "plan",
                            "error",
                            format!(
                                "✗ {name}: the library it is built against is incomplete ({})",
                                named_parts.join(", ")
                            ),
                            None,
                        );
                        return serde_json::json!({
                            "success": false,
                            "error": crate::subsystems::project::component_readiness::refusal(
                                &ident, &gaps,
                            ),
                            "gaps": gaps,
                        });
                    }
                }
            }
        }

        // ── The spec ──
        //
        // What this component **is** is read before anything is asked of a model: the fill prose the
        // edit box starts from, the part its facts are looked up by, and the record that says who
        // decided it. A component that predates this graph is backfilled here — its own
        // `CMakeLists.txt` states its kind, and a `SPIRE.component.yaml` an older flow left beside it
        // is imported once, because the graph holds nothing yet — so every component, old or new,
        // reaches the fill through one door.
        let library = crate::build::edit_history::library_name(&root.to_string_lossy());
        // **One door for the record**, the same one the audit verbs use: the library's own store for
        // the library root, the project graph for an application's component. This edit *writes* the
        // history and the spec that `idf_component_history` and `idf_component_audit` read, so a
        // record written to a different graph from the one those read is a record nobody sees — which
        // is exactly what a chat fill did whenever the library was not also the open project.
        let record_graph = self.component_graph_for(&root).await;
        let (mut spec, backfilled) =
            match crate::subsystems::project::component_persist::backfill_component_spec(
                &record_graph,
                &root,
                &library,
                &name,
            )
            .await
            {
                Ok(found) => found,
                // **The spec is a note, not the edit.** A graph that cannot be read or written must
                // not turn a writable component into an unwritable one — the edit history makes the
                // same bargain below — so the spec the tree states is used in memory, and the next
                // read with a working store backfills it. A name with no directory, or a manifest
                // that states no kind, is still a refusal: there is nothing to write from.
                Err(e) => {
                    tracing::warn!(
                        "[COORDINATOR] idf_component_edit {name}: its spec could not be read or backfilled ({e}); falling back to what the tree states"
                    );
                    match crate::subsystems::project::component_persist::implied_component_spec(
                        &root, &name,
                    ) {
                        Ok(spec) => (spec, false),
                        Err(e) => return serde_json::json!({ "success": false, "error": e }),
                    }
                }
            };
        if backfilled {
            tracing::info!(
                "[COORDINATOR] idf_component_edit {name}: backfilled its spec from the tree"
            );
        }
        // The **kind** has to agree with the component's own `CMakeLists.txt`: the manifest decided
        // the skeleton, and a spec that says otherwise describes a different component. Refused
        // before the prompt is built, because the kind is what decides the request's structure.
        if let Err(e) = crate::subsystems::project::component_persist::check_kind(&root, &spec) {
            self.activity("llm", "plan", "error", format!("✗ {name}: {e}"), None);
            return serde_json::json!({ "success": false, "error": e });
        }

        // The spec's prose is what the component is *for*, so it is the instruction when the caller
        // states none — a headless caller naming only the component still gets the contract it was
        // created with. The caller's own words, when there are any, win.
        let asked = instruction.clone();
        let instruction = if instruction.trim().is_empty() {
            spec.description.clone()
        } else {
            instruction
        };
        // The **part** the spec names is the authoritative `device-facts` key; the directory's own
        // name is only the fallback for a driver whose spec has not learned its part yet.
        let part = spec
            .device
            .as_ref()
            .map(|device| device.part.clone())
            .unwrap_or_else(|| spec.name.clone());

        // Retrieval is **pre-fetched**, not a tool the model calls: the edit runs through
        // `run_code_modify`, whose loop is one prompt with no tools, so whatever the model can see has
        // to be in the prompt before it is asked. Best-effort by design — a component must still be
        // writable with no corpus, no RAG actor (the standalone binary) or no embedder, so every
        // failure here is an empty section rather than a refusal.
        //
        // `domain` is an **override**: naming one replaces the pair with that corpus alone, which is
        // what makes a single corpus selectable from the UI. Empty asks the pair (the facts for the
        // bytes, `esp-idf-lib` for the structure) — see `retrieve_component_reference`.
        let domain = args
            .get("domain")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let top_k = args.get("top_k").and_then(|v| v.as_u64()).unwrap_or(3) as usize;
        let reference = self
            .retrieve_component_reference(spec.kind, &part, &domain, top_k)
            .await;

        let request = match crate::build::idf_projects::component_edit_request(
            &root,
            &name,
            &instruction,
            &reference.markdown,
            &spec.invariants,
        ) {
            Ok(request) => request,
            Err(e) => return serde_json::json!({ "success": false, "error": e }),
        };

        // The gate has to be **runnable** before anything is planned. A change whose check cannot run
        // is an unattended write, which is the one thing this path exists to prevent — and a missing
        // `cmake` would otherwise look like a clean build (no errors) rather than like no check at all.
        if let Err(e) = crate::build::idf_projects::build_host_test(&root, &name).await {
            self.activity(
                "build",
                "compile",
                "error",
                format!("✗ {name}: the gate cannot run ({e})"),
                None,
            );
            return serde_json::json!({
                "success": false,
                "error": e,
                "output": format!("Component edit refused: {e}"),
            });
        }

        let platform = args
            .get("platform")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(str::to_string);

        let backend = CoordinatorComponentModify {
            coord: self,
            scope: crate::build::idf_projects::component_scope(&root, &name),
            root,
            name,
            // The gate's third leg is a question about a **unit** — an actor or a stage, whose
            // source is definitions against a header that declares its class. A driver's source is
            // written from a datasheet and a library component's from its protocol; neither is a
            // second copy of a class, so neither is asked.
            unit: matches!(
                spec.kind,
                crate::build::idf_projects::ComponentKind::Actor
                    | crate::build::idf_projects::ComponentKind::Stage
            ),
            platform,
            compiled: std::sync::Mutex::new(None),
            failed_build_output: std::sync::Mutex::new(None),
            failed_test_output: std::sync::Mutex::new(None),
            failed_shape_output: std::sync::Mutex::new(None),
        };
        // A plan is one intent, but a rejection is not always the end of the run. The failures that
        // recur here are *mechanical* — a record laid out as a struct and `static_assert`ed against a
        // size that padding makes wrong — and the compiler names the fix, so re-asking with its words
        // is a correction rather than another roll of the dice. `COMPONENT_EDIT_MAX_ATTEMPTS` is a
        // ceiling, not a target: a normal fill lands on the first attempt. The backend is reused on
        // purpose, so its `failed_build_output`/`failed_test_output` hold the rejected attempt's own
        // text — which `begin_attempt` keeps from bleeding into the *next* attempt's diagnosis.
        let mut report = crate::build::modify_code::run_code_modify_with_retry(
            &backend,
            &request,
            &backend.scope,
            COMPONENT_EDIT_MAX_ATTEMPTS,
            || {
                let failure = backend
                    .failed_build_output()
                    .or_else(|| backend.failed_test_output())
                    .or_else(|| backend.failed_shape_output());
                // The retry is only reached here, so the pane can say what is about to happen
                // instead of the user watching a second build appear for no stated reason.
                if failure.is_some() {
                    backend.coord.activity(
                        "llm",
                        "plan",
                        "warning",
                        format!(
                            "↻ {}: the gate rejected that attempt — re-asking with the rejection's own words",
                            backend.name
                        ),
                        None,
                    );
                }
                failure
            },
        )
        .await;
        // A rejection the counts do not explain, named before the result is printed: the source uses
        // members its header does not declare and the header was never part of the change, so what
        // is missing is half of the pair rather than a detail of the code. Pushed here, ahead of
        // `report_activity`, so the result pane — and the edit record written below — carry it.
        if let Some(note) = crate::build::idf_projects::header_body_mismatch(&report) {
            report.caveats.push(note);
        }
        self.report_activity(&format!("Component {}", backend.name), &report, started);

        // The compiler's own words, when the round was rejected because the host test did not build.
        // The per-file map holds only `file:line:col: error:` lines; a `REQUIRES` mistake, or a link
        // error on a mismatch between the three files, names no file at all — so without this the
        // rejection would tell the caller nothing it can act on. Logged as well as returned, so a run
        // is diagnosable from `spire-ui.log` alone.
        let build_output = backend.failed_build_output();
        if let Some(text) = &build_output {
            tracing::info!(
                "[COORDINATOR] idf_component_edit {}: host test did not build, raw output:\n{}",
                backend.name,
                text
            );
        }

        let verified = format!("{:?}", report.verified);
        // What the optional gate did, in the caller's terms rather than left to be inferred from
        // the spine's generic "target tests" wording.
        let chip_build = if backend.platform.is_some() {
            "run: the chip build is part of this gate"
        } else {
            "not run: no chip named, so nothing here was checked against the real IDF driver"
        };

        // ── The record ──
        //
        // The instruction is the one thing in this run that no report carries: what was *asked*.
        // It is what answers "why does this file look like this" months later, and until it is in
        // the graph its only home is a chat transcript. So the run is written down as typed nodes —
        // a `Module` spine per component, an `EditRecord` per run, and a `has_edit` edge between
        // them — in the component's own store, so it survives restarts the way the composition does.
        //
        // Prior history is read *first*: what a caller wants from `history` is what was asked
        // **before** this run, not an echo of the record this run just wrote.
        //
        // Both halves are **best-effort**. The edit has already passed its gate, so a graph that
        // cannot be reached or written is a lost note, not a lost edit — turning a good edit into a
        // failed one because memory did not land is the one outcome worth avoiding.
        let root_as_str = backend.root.to_string_lossy().to_string();
        let history = crate::build::edit_history::component_edit_history(
            &record_graph,
            &root_as_str,
            &backend.name,
            crate::build::edit_history::RESPONSE_HISTORY_LIMIT,
        )
        .await;
        let recorded = crate::build::edit_history::record_component_edit(
            &record_graph,
            &crate::build::edit_history::EditFacts {
                instruction: &asked,
                component: &backend.name,
                root: &root_as_str,
                success: report.success,
                verified: &verified,
                up_to_date: report.up_to_date,
                files_changed: &report.files_changed,
                files_reverted: &report.files_reverted,
                files_skipped: &report.files_skipped,
                chip_build,
                caveats: &report.caveats,
            },
        )
        .await;
        if let Err(e) = &recorded {
            tracing::warn!(
                "[COORDINATOR] idf_component_edit {}: the edit was not recorded: {e}",
                backend.name
            );
        }

        // ── The decision ──
        //
        // A fill that passed its gate **is** what the component now is: the words it was asked and
        // the documents it was written from are the spec. Recording them is what makes the next edit
        // start from this run rather than from whatever the component was created with — and it is
        // what the record beside the spec ratifies.
        //
        // Best-effort like the history above: the code is kept and checked, so a graph that cannot be
        // written is a lost note rather than a failed edit — *said*, though, because a decision that
        // did not land while the answer said `success: true` is how a record goes stale in silence.
        //
        // What did land is reported as well. The record this fill read can be the one thing in the app
        // that is wrong (`sen66` cited a neighbour's page), and the store refuses such a fact: keeping
        // it would drop the decision on the floor. So the facts this component cannot follow are
        // dropped *before* the store sees them, and named in the answer.
        let mut spec_recorded = false;
        let mut spec_error: Option<String> = None;
        let mut spec_dropped_facts: Vec<String> = Vec::new();
        if report.success {
            if !asked.trim().is_empty() {
                spec.description = asked.trim().to_string();
            }
            crate::subsystems::project::component_spec::merge_facts(
                &mut spec.facts,
                &reference.facts,
            );
            spec_dropped_facts =
                crate::subsystems::project::component_provenance::drop_unfollowable_facts(
                    &mut spec,
                );
            // The catalogue owns the build requirements (`kconfig`, `seam`, `host_test_requires`):
            // they are what the scaffold applies, not a matter of authorship. Re-state them on the
            // spec this fill loaded so a stale graph record — one that predates them, or had them
            // stripped by an older write — cannot be stored and rendered back over the copy beside
            // the component. On a component the catalogue does not describe this is a no-op.
            crate::subsystems::project::component_rows::state_requirements_on(&mut spec);
            match crate::subsystems::project::component_persist::store_component_spec(
                &record_graph,
                &library,
                &spec,
            )
            .await
            {
                Ok(_) => {
                    spec_recorded = true;
                    let decided =
                        crate::subsystems::project::component_persist::decide_component_spec(
                            &record_graph,
                            &library,
                            &spec,
                            crate::subsystems::project::component_spec::ComponentSource::Filled,
                        )
                        .await;
                    if let Err(e) = decided {
                        tracing::warn!(
                            "[COORDINATOR] idf_component_edit {}: the spec was stored but its decision was not recorded: {e}",
                            backend.name
                        );
                    }
                    if let Err(e) =
                        crate::subsystems::project::component_persist::write_component_spec_file(
                            &backend.root,
                            &backend.name,
                            &spec,
                        )
                    {
                        tracing::warn!(
                            "[COORDINATOR] idf_component_edit {}: SPIRE.component.yaml was not written: {e}",
                            backend.name
                        );
                    }
                }
                Err(e) => {
                    tracing::warn!(
                        "[COORDINATOR] idf_component_edit {}: the spec was not updated: {e}",
                        backend.name
                    );
                    spec_error = Some(e);
                }
            }
        }

        serde_json::json!({
            "success": report.success,
            // Which component this verdict is about. The chat flow reads completion from the
            // *result* rather than from the model's prose, and a result that does not name its
            // component cannot be told apart from an edit of a different one.
            "component": backend.name,
            "root": root_as_str,
            // The spec the component is left with — so a caller can refresh what it shows without a
            // second read. On a refused run it is the spec the run started from.
            "spec": serde_json::to_value(&spec).unwrap_or(serde_json::Value::Null),
            "verified": verified,
            "chip_build": chip_build,
            // What the lookups found, named by corpus rather than reduced to a yes/no: a run where the
            // facts answered and the precedents did not is a different situation from one where
            // neither did, and only the names say which happened.
            "reference": reference.report(),
            // What became of the **record**, not the code — the one thing this answer used to leave a
            // caller to guess. `spec_recorded` false with a `spec_error` is a decision that did not
            // land; `spec_dropped_facts` names the documents the fill had to drop, in the check's own
            // words, because the record it read cited them and this component cannot follow them.
            "spec_recorded": spec_recorded,
            "spec_error": spec_error,
            "spec_dropped_facts": spec_dropped_facts,
            "files_changed": report.files_changed,
            "files_reverted": report.files_reverted,
            "files_skipped": report.files_skipped,
            // A no-op, not a failure: the files already said what was asked. Surfaced so a caller can
            // tell "nothing to do" apart from "the model proposed nothing".
            "up_to_date": report.up_to_date,
            "caveats": report.caveats,
            // The raw compiler/linker text, so a rejection that names no file is still actionable.
            "build_output": build_output,
            // `ctest`'s own text, when the round was caught by the *test* rather than the build: the
            // case that failed and what it expected. A bare "host tests failed" is not a diagnosis.
            "test_output": backend.failed_test_output(),
            // The gate's third leg, when the round was caught by the *structure* rather than the build or
            // the test: why the source was not the unit. A green build and a green test say the
            // second class works; only this says the first was never implemented.
            "shape_output": backend.failed_shape_output(),
            // What was asked of this component **before** this run, newest first — the visible half
            // of the record, so a caller can see that a request is a repeat, and that the history is
            // accumulating rather than being claimed. Empty is honest: nothing recorded yet.
            "history": history,
            "output": report.summary(),
        })
    }

    /// `idf-component/history` — the recorded edits of one component, newest first.
    ///
    /// Read-only, and answered here because the record lives in a memory graph this actor reaches —
    /// the library's own store for the library root (`component_graph_for`), the project graph for an
    /// application. That is the same store `idf-component/edit` writes to. That tool's response
    /// already embeds the last few records; this method is the on-demand read behind a history pane, so
    /// a caller can ask for more than the inline window shows, or read the record with no edit in flight.
    async fn handle_idf_component_history(&self, args: &serde_json::Value) -> serde_json::Value {
        // Same default as `idf_component_edit`: a chat turn is never told a machine path, and the
        // vendored component library is where a component's history lives. The Components sheet
        // passes its project's root explicitly, so this only fills in for a caller that names none.
        let root = args
            .get("root")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| crate::library::library_root().display().to_string());
        let component = args
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if component.is_empty() {
            return serde_json::json!({
                "success": false,
                "error": "idf_component_history needs 'name' (the component)",
            });
        }
        // Bounded like the write side: a stray `limit` cannot pull the whole store, and the reader
        // orders within its own (generous) ceiling before truncating to this.
        let limit = args
            .get("limit")
            .and_then(|v| v.as_u64())
            .unwrap_or(50)
            .clamp(1, 200) as u32;
        // The library's edit history is in the library's own store; a project's in the open
        // project's graph.
        let root_path = std::path::PathBuf::from(&root);
        let graph = self.component_graph_for(&root_path).await;
        let history =
            crate::build::edit_history::component_edit_history(&graph, &root, &component, limit)
                .await;
        serde_json::json!({
            "success": true,
            "component": component,
            "count": history.len(),
            "history": history,
        })
    }

    /// `idf-component/audit`, `idf-component/repair`, `idf-component/backfill` and
    /// `idf-component/spec` — the verbs that read and write a component's *record*, for the same
    /// reason as the history above: the record lives in a graph this actor reaches and which is not
    /// always the project's.
    ///
    /// They used to go straight to the build manager, which holds only the project graph: with no
    /// project open that answer was `GraphDb not initialized`, the sheet's buttons did nothing, and a
    /// library nobody had opened looked like a library with no record. So the door and the store are
    /// chosen here ([`Self::component_graph_for`]): the library's own store for the library root, the
    /// project graph for an application's components.
    ///
    /// The revision rides in this door although it is not a *check*: it writes the record the three
    /// checks read, so a revision written to one store and an audit read from another is a revision
    /// nobody sees.
    ///
    /// The answer's *structure* stays in the subsystems
    /// ([`crate::subsystems::project::component_provenance::audit_answer`] and its siblings, and
    /// [`crate::subsystems::project::component_persist::revise_component_spec`]) where a model's
    /// `tools/call` reads it too, so a button and a tool call cannot describe one tree two ways.
    async fn handle_idf_component_record(
        &self,
        tool: &str,
        args: &serde_json::Value,
    ) -> serde_json::Value {
        use crate::subsystems::project::{component_persist, component_provenance};
        let root = component_provenance::requested_root(args);
        let graph = self
            .component_graph_for(&std::path::PathBuf::from(&root))
            .await;
        match tool {
            "idf_component_audit" => component_provenance::audit_answer(&graph, args).await,
            "idf_component_repair" => component_provenance::repair_answer(&graph, args).await,
            "idf_component_spec" => component_persist::revise_component_spec(&graph, args).await,
            _ => component_persist::backfill_answer(&graph, args).await,
        }
    }

    /// What the knowledge store already holds about a component's device, as prompt-ready markdown.
    ///
    /// **Pre-fetched, not a tool.** `idf_component_edit` runs through `run_code_modify`, whose loop is
    /// one prompt with no tool calls, so a model that wanted to look the device up could not — what it
    /// can see has to be in the prompt *before* it is asked. This is the seam that puts it there.
    ///
    /// **Two corpora, asked together** (see `component_device_lookups`): the part number against
    /// `device-facts`, the only source of *this* device's bytes, and the device in prose against
    /// `esp-idf-lib`, where its structure comes from. Each section is labelled with what it is evidence
    /// *of*, because a model told to write a protocol from retrieved material has to know which block
    /// states the command words and which is a comparable device's driver — taking the second one's
    /// command word is the failure this pairing exists to prevent.
    ///
    /// `domain` is an **override that replaces the pair with the one corpus it names**, which is what
    /// keeps a corpus selectable from the UI. The query follows the corpus: naming `device-facts` asks
    /// it by part number, naming anything else asks in prose, which is what a corpus of code is
    /// matched by.
    ///
    /// **Best-effort by design.** A protocol must still be writable with no corpus, no RAG actor (the
    /// standalone binary) or no embedder, so every failure here — nothing to ask for, no actor, a send
    /// that cannot be delivered, a retrieval that errors — is empty rather than a refusal. The caller
    /// reports which it was; the edit itself never fails because knowledge was missing.
    async fn retrieve_component_reference(
        &self,
        kind: crate::build::idf_projects::ComponentKind,
        part: &str,
        domain: &str,
        top_k: usize,
    ) -> ComponentReference {
        use crate::build::idf_projects::{
            ReferenceRole, DEVICE_FACTS_DOMAIN, DRIVER_PRECEDENTS_DOMAIN,
        };

        // A library has no device behind it, so there is nothing to look up and no query to make —
        // and a driver whose spec names no part has nothing to ask the corpus *about*.
        let Some(lookups) = crate::build::idf_projects::device_lookups(kind, Some(part)) else {
            return ComponentReference::none();
        };
        let Ok((deps, _)) = self.ffi_deps() else {
            return ComponentReference::none();
        };
        // Owned, and not borrowed from `deps`: the sends below are awaited, and the deps
        // must not be held across them.
        let rag_tx = deps.rag_tx.clone();

        let mut asked: Vec<(String, String, ReferenceRole)> = Vec::new();
        if domain.is_empty() {
            asked.push((
                DEVICE_FACTS_DOMAIN.to_string(),
                lookups.facts,
                ReferenceRole::DeviceFacts,
            ));
            asked.push((
                DRIVER_PRECEDENTS_DOMAIN.to_string(),
                lookups.precedents,
                ReferenceRole::DriverPrecedent,
            ));
        } else if domain == DEVICE_FACTS_DOMAIN {
            asked.push((
                domain.to_string(),
                lookups.facts,
                ReferenceRole::DeviceFacts,
            ));
        } else {
            asked.push((
                domain.to_string(),
                lookups.precedents,
                ReferenceRole::DriverPrecedent,
            ));
        }
        let mut sections: Vec<(String, Vec<RagChunkResult>)> = Vec::new();
        for (corpus, query, role) in asked {
            // A part number is a **key**, and the facts corpus is keyed by it — but the embedding of
            // a bare key is nearly noise, so the document named for the part can rank below a
            // neighbour that shares the corpus's boilerplate. Ask for enough chunks to hold the whole
            // corpus, put the part's own document first, and then show only what the caller asked
            // for: the answer is the part's, and the near-misses stay as the context they are for.
            let device = role == ReferenceRole::DeviceFacts;
            let ask = if device {
                top_k.max(crate::actors::rag_bundle::FACTS_DOCS.len())
            } else {
                top_k
            };
            let mut chunks = rag_query_corpus(&rag_tx, &corpus, &query, ask).await;
            if device {
                crate::build::idf_projects::promote_part_document(part, &mut chunks);
                chunks.truncate(top_k.max(1));
            }
            sections.push((
                crate::build::idf_projects::reference_heading(role, &corpus),
                chunks,
            ));
        }

        let borrowed: Vec<(String, &[RagChunkResult])> = sections
            .iter()
            .map(|(title, chunks)| (title.clone(), chunks.as_slice()))
            .collect();
        // The **documents** behind the material, as references into the corpora rather than their
        // text: a component's spec records what it was written from, and the text itself stays in the
        // knowledge store where a later fill can retrieve it again.
        //
        // One document per corpus — the highest-ranked non-empty chunk — and not the whole of
        // `top_k`. That first chunk is what the prompt presents as the answer ("the device's own
        // protocol", "somebody else's driver"); the rest is context, and recording it claims the spec
        // stands on its near-misses. A live `sht20` fill retrieved `sht30.md` and `bmi270.md` beside
        // the part's own document, and a spec that listed all three would be describing a corpus
        // rather than a component.
        let facts = documents_from_sections(&sections, part);

        ComponentReference {
            markdown: crate::build::idf_projects::format_retrieved_reference(&borrowed),
            // Reported per corpus: the situation this seam was built for was not an error but a wrong
            // answer, so "the facts answered and the precedents did not" has to be distinguishable
            // from "neither answered" — which is what the list says and an empty string cannot.
            answered: sections
                .iter()
                .filter(|(_, chunks)| chunks.iter().any(|c| !c.text.trim().is_empty()))
                .map(|(title, _)| title.clone())
                .collect(),
            facts,
        }
    }
}

/// What a pre-fetch found, for the prompt and for the report.
///
/// The two are kept together because they are two views of one fact — what the store had — and the
/// report is what makes a *silent* miss visible. The failure this seam was built for was not an
/// error but a wrong answer: a `sht20` edit was handed `sht3x`'s commands and nothing said so, so the
/// report has to distinguish "nothing was retrieved" from "something was, and from this corpus".
struct ComponentReference {
    /// The labelled sections, as prompt-ready markdown. Empty when nothing was found.
    markdown: String,
    /// The heading of each section that had material, in the order it was asked.
    answered: Vec<String>,
    /// The corpus documents the material came from, deduplicated — what the spec records it stands on.
    facts: Vec<crate::subsystems::project::component_spec::FactRef>,
}

impl ComponentReference {
    /// Nothing found — no device behind the component, no store, or no corpus that could answer.
    fn none() -> Self {
        Self {
            markdown: String::new(),
            answered: Vec::new(),
            facts: Vec::new(),
        }
    }

    /// The `"reference"` line of the RPC result, in the caller's terms rather than left to be
    /// inferred from whether the output happens to mention a source.
    fn report(&self) -> String {
        if self.answered.is_empty() {
            return "none: nothing was retrieved for this component, so the prompt carried only what \
                    was typed"
                .to_string();
        }
        format!(
            "used: retrieved material was put in the prompt the model wrote the protocol from — {}",
            self.answered.join("; ")
        )
    }
}

/// One retrieval against one corpus, or an empty result when the RAG actor cannot answer.
///
/// Deliberately silent: a store that is missing, a corpus that was never ingested and a query that
/// matched nothing all arrive here as "no chunks", and all three mean the same thing to the caller —
/// nothing to show, and nothing to refuse over.
async fn rag_query_corpus(
    rag_tx: &mpsc::Sender<RagMessage>,
    corpus: &str,
    query: &str,
    top_k: usize,
) -> Vec<RagChunkResult> {
    let (reply, rx) = tokio::sync::oneshot::channel();
    if rag_tx
        .send(RagMessage::Query {
            domain: corpus.to_string(),
            query: query.to_string(),
            top_k,
            reply_to: reply,
        })
        .await
        .is_err()
    {
        return Vec::new();
    }
    match rx.await {
        Ok(Ok(chunks)) => chunks,
        _ => Vec::new(),
    }
}

/// The documents a fill **stands on**, from what retrieval returned.
///
/// One per section — the highest-ranked chunk that carried text — because a section is one corpus
/// asked one question, and its first answer is the document the prompt leads with. An empty chunk is
/// skipped (it says nothing, so it is not a source), and a corpus that answered nothing contributes
/// nothing rather than an empty reference.
///
/// **`device-facts` takes one more rule**: the document must be *this part's own*. A neighbour may be
/// in the prompt — that is what the near-misses are for — but it is material to compare against, not
/// evidence the spec stands on. A live batch recorded `bmi270.md` into `axp2101`'s spec and
/// `gt911.md` into `ili9342`'s before this rule existed, and from then on the prompt for those parts
/// would have carried another device's protocol as their own.
fn documents_from_sections(
    sections: &[(String, Vec<RagChunkResult>)],
    part: &str,
) -> Vec<crate::subsystems::project::component_spec::FactRef> {
    let mut facts = Vec::new();
    for (_, chunks) in sections {
        let Some(chunk) = chunks.iter().find(|c| {
            !c.text.trim().is_empty()
                && (c.domain != crate::build::idf_projects::DEVICE_FACTS_DOMAIN
                    || crate::build::idf_projects::document_is_the_parts_own(part, &c.source_path))
        }) else {
            continue;
        };
        crate::subsystems::project::component_spec::merge_facts(
            &mut facts,
            &[crate::subsystems::project::component_spec::FactRef {
                corpus: chunk.domain.clone(),
                source: document_name(&chunk.source_path),
            }],
        );
    }
    facts
}

/// A document's **name** from a chunk's source path: `docs/sht20.md` → `sht20.md`.
///
/// The name is the corpus's key — it is what the seam asks for and what a person reads in a rendered
/// spec — while the path is where this ingest happened to find it. Recording the path would put
/// `sht20.md` and `docs/sht20.md` in one spec as if they were two documents.
fn document_name(source_path: &str) -> String {
    source_path
        .rsplit(|c| c == '/' || c == '\\')
        .next()
        .unwrap_or(source_path)
        .to_string()
}

/// Source files the model may consider when the caller named no scope.
///
/// Bounded and shallow on purpose: this is a prompt, not an index. A project with
/// thousands of files would blow the context long before the extra names helped, and
/// build outputs would drown the real sources.
fn source_files(root: &std::path::Path, limit: usize) -> Vec<std::path::PathBuf> {
    const EXTENSIONS: [&str; 12] = [
        "cpp", "cc", "cxx", "c", "hpp", "h", "hh", "hxx", "py", "rs", "js", "ts",
    ];
    const SKIP: [&str; 8] = [
        "build",
        "builddir",
        "target",
        "node_modules",
        ".git",
        "out",
        "dist",
        "venv",
    ];
    let mut found = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            if path.is_dir() {
                if name.starts_with('.')
                    || name.starts_with("build-")
                    || SKIP.contains(&name.as_str())
                {
                    continue;
                }
                stack.push(path);
            } else if path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| EXTENSIONS.contains(&e))
                .unwrap_or(false)
            {
                found.push(path);
                if found.len() >= limit {
                    found.sort();
                    return found;
                }
            }
        }
    }
    found.sort();
    found
}

/// Bridges an **`idf_component_edit`** run to the component's own host test.
///
/// Same spine as `modify/code` ([`crate::build::modify_code`]), different acceptance rule: the compile
/// it measures is the component's **host test**, built by CMake on this machine, and the test leg is
/// `ctest` over that binary. No board, no chip, no IDF — which is what makes writing a protocol a
/// matter of seconds.
///
/// The chip build rides on [`CodeModifyBackend::target_tests`], which is the leg the spine already
/// treats as optional: naming a chip adds it, naming none leaves it out **and says so** in the report,
/// rather than quietly calling the change verified.
struct CoordinatorComponentModify<'a> {
    coord: &'a CoordinatorActor,
    /// The files the model may rewrite — never the manifest, the seam or the fake.
    scope: Vec<std::path::PathBuf>,
    root: std::path::PathBuf,
    /// The component, by the name the caller used.
    name: String,
    /// Whether this component is a **unit** — an actor or a stage — the only kind the gate's third
    /// leg asks about. A driver is written from a datasheet and a library component from its own
    /// protocol; neither is judged by whether its source could be a second copy of its class.
    unit: bool,
    /// The chip to build for, when the caller named one.
    platform: Option<String>,
    /// Whether the last compile succeeded. `build` records it and `host_tests` reads it, so `ctest`
    /// never runs a binary the failed build did not replace.
    compiled: std::sync::Mutex<Option<bool>>,
    /// The raw text of the last **failed** build — the compiler's and the linker's own words, kept
    /// because [`ErrorsByFile`] carries only `file:line:col: error:` lines and drops the rest. A
    /// cross-file mismatch (the header declares a member the `.cpp` never defines) surfaces as a
    /// *link* error — `Undefined symbols … ld: symbol(s) not found` — which names no file and no line,
    /// so the per-file map cannot hold it and the rejection would otherwise read as a shrug. Only a
    /// failure writes here, so the clean re-measure taken after the revert cannot overwrite the one
    /// build whose output explains why the change was not kept.
    failed_build_output: std::sync::Mutex<Option<String>>,
    /// The host test's own words when it **failed** — the case and what it expected. `ctest` is asked
    /// for `--output-on-failure`, so this is the diagnosis rather than a bare "tests failed". Same
    /// rule as the build output above: only a failure writes here, so the clean re-measure after a
    /// rollback cannot overwrite the run whose output explains why the change was not kept.
    failed_test_output: std::sync::Mutex<Option<String>>,
    /// The gate's third leg when it **refused** the last attempt: why the source on disk was not the
    /// unit — a re-declared class, a header written into the source, or no include of its own header.
    /// Same rule as the two above: only a refusal writes here, so the clean re-measure taken after the
    /// rollback cannot overwrite the answer whose structure explains the rejection.
    failed_shape_output: std::sync::Mutex<Option<String>>,
}

#[async_trait]
impl crate::build::modify_code::CodeModifyBackend for CoordinatorComponentModify<'_> {
    async fn plan(
        &self,
        prompt: &str,
        scope: &[std::path::PathBuf],
    ) -> Result<Option<Vec<crate::build::modify_code::PlannedChange>>, String> {
        // A component's header, source and test are one contract in three files, so every one of them
        // is rewritten — the model does not get to pick a subset that cannot agree with itself. The
        // plan is then put through the same repairs a scaffolded fill gets, so what the spine writes
        // is what the gate measures.
        let Some(changes) = self.coord.plan_rewrites(prompt, scope, true).await? else {
            return Ok(None);
        };
        Ok(Some(self.repaired(changes)))
    }

    async fn build(&self) -> crate::build::autofix::ErrorsByFile {
        let started = std::time::Instant::now();
        self.coord.activity(
            "build",
            "compile",
            "info",
            format!("Building the host test for {}…", self.name),
            None,
        );
        let outcome = crate::build::idf_projects::build_host_test(&self.root, &self.name).await;
        match outcome {
            Ok(built) => {
                *self.compiled.lock().unwrap() = Some(built.success);
                if built.success {
                    self.coord.activity(
                        "build",
                        "compile",
                        "finished",
                        format!("✓ Host test builds · {}", elapsed_label(started)),
                        None,
                    );
                    return crate::build::autofix::ErrorsByFile::new();
                }
                // The commands' own output, kept before the per-file map is built: a link error (the
                // common structure of a cross-file mismatch) has no `file:line:col`, so it exists only here.
                *self.failed_build_output.lock().unwrap() = Some(built.output.clone());
                // A failed build is reported per file where the compiler named one, and under the
                // component itself where it did not (a missing `REQUIRES`, a link error): an empty map
                // would read as a clean compile.
                if built.build_errors.is_empty() {
                    self.coord.activity(
                        "build",
                        "compile",
                        "error",
                        format!(
                            "✗ Host test does not build — no compiler error named a file · {}",
                            elapsed_label(started)
                        ),
                        None,
                    );
                    let mut errors = crate::build::autofix::ErrorsByFile::new();
                    errors.insert(
                        format!("components/{}", self.name),
                        vec![crate::build::autofix::Diagnostic {
                            message:
                                "the host test did not build, and no compiler error named a file"
                                    .into(),
                            line: None,
                            column: None,
                        }],
                    );
                    return errors;
                }
                let total: usize = built.build_errors.values().map(|v| v.len()).sum();
                self.coord.activity(
                    "build",
                    "compile",
                    "error",
                    format!(
                        "✗ Host test does not build — {total} error(s) in {} file(s) · {}",
                        built.build_errors.len(),
                        elapsed_label(started)
                    ),
                    None,
                );
                // The first errors in the compiler's own words: a rollback the pane cannot explain
                // is the one a person has to re-run by hand to find out why.
                let first_errors: Vec<(String, String)> = built
                    .build_errors
                    .iter()
                    .flat_map(|(file, errors)| {
                        errors
                            .first()
                            .map(|error| (file.clone(), error.message.clone()))
                    })
                    .take(5)
                    .collect();
                for (file, error) in first_errors {
                    self.coord.activity(
                        "build",
                        "compile",
                        "error",
                        clip(&error, 220),
                        Some(&file),
                    );
                }
                built.build_errors
            }
            Err(e) => {
                *self.compiled.lock().unwrap() = Some(false);
                *self.failed_build_output.lock().unwrap() = Some(e.clone());
                self.coord.activity(
                    "build",
                    "compile",
                    "error",
                    format!(
                        "✗ The host test could not be built ({}) · {}",
                        clip(&e, 200),
                        elapsed_label(started)
                    ),
                    None,
                );
                let mut errors = crate::build::autofix::ErrorsByFile::new();
                errors.insert(
                    format!("components/{}", self.name),
                    vec![crate::build::autofix::Diagnostic {
                        message: e,
                        line: None,
                        column: None,
                    }],
                );
                errors
            }
        }
    }

    async fn host_tests(&self) -> Option<bool> {
        // Nothing was re-linked, so there is nothing to run: a pass here would be the *previous*
        // protocol's result, reported as if it were this one's.
        if *self.compiled.lock().unwrap() != Some(true) {
            self.coord.activity(
                "test",
                "test",
                "warning",
                format!(
                    "Host tests not run for {}: the host test did not build",
                    self.name
                ),
                None,
            );
            return None;
        }
        let started = std::time::Instant::now();
        self.coord.activity(
            "test",
            "test",
            "info",
            format!("Running the host tests for {}…", self.name),
            None,
        );
        match crate::build::idf_projects::run_host_test_binary(&self.root, &self.name).await {
            Ok(run) => {
                if !run.success {
                    self.coord.activity(
                        "test",
                        "test",
                        "error",
                        format!("✗ Host tests FAILED · {}", elapsed_label(started)),
                        None,
                    );
                    // `ctest --output-on-failure`: the failing case is the whole diagnosis, and the
                    // pane is where someone watches it appear.
                    for line in failure_lines(&run.output, 4) {
                        self.coord.activity("test", "test", "error", line, None);
                    }
                    // Keep `ctest`'s own words: the failing case is the whole diagnosis.
                    *self.failed_test_output.lock().unwrap() = Some(run.output);
                } else {
                    self.coord.activity(
                        "test",
                        "test",
                        "finished",
                        format!("✓ Host tests passed · {}", elapsed_label(started)),
                        None,
                    );
                }
                Some(run.success)
            }
            Err(e) => {
                self.coord.activity(
                    "test",
                    "test",
                    "warning",
                    format!(
                        "Host tests did not run ({}) · {}",
                        clip(&e, 200),
                        elapsed_label(started)
                    ),
                    None,
                );
                // No test to run is not a failure (`None`), but the reason is worth carrying: a
                // missing `CMakeLists.txt` and a broken `ctest` are different situations, and both
                // reach here as "the test leg did not run".
                *self.failed_test_output.lock().unwrap() = Some(e);
                None
            }
        }
    }

    async fn target_tests(&self) -> Option<bool> {
        // The optional gate. `None` for "no chip named", which the spine turns into a stated caveat
        // rather than a silent pass.
        let platform = self.platform.as_ref()?;
        let started = std::time::Instant::now();
        self.coord.activity(
            "build",
            "compile",
            "info",
            format!("Building for the {platform} chip…"),
            None,
        );
        let result = self
            .coord
            .call_tool_json(
                "build_build",
                serde_json::json!({ "path": self.root, "platform": platform }),
            )
            .await;
        let passed = result.get("success").and_then(|v| v.as_bool());
        let (line, level) = match passed {
            Some(true) => (
                format!("✓ Chip build succeeded · {}", elapsed_label(started)),
                "finished",
            ),
            Some(false) => (
                format!("✗ Chip build failed · {}", elapsed_label(started)),
                "error",
            ),
            None => ("Chip build: no result reported".to_string(), "warning"),
        };
        self.coord.activity("build", "compile", level, line, None);
        passed
    }

    /// The gate's **third leg**: whether the source on disk is still the unit, in
    /// [`redeclared_contract`](crate::build::idf_projects::redeclared_contract)'s own words.
    ///
    /// Read *after* the build and the tests, from the bytes they built, so the normalizer and the
    /// fold (see [`Self::repaired`]) have already run — this judges what the test judged. A **unit**
    /// is the only kind asked about: a driver's source is written from a datasheet and a library
    /// component's from its protocol, and neither is a class that could be re-declared beside its
    /// header's.
    fn redeclared_contract(&self) -> Option<String> {
        self.structure_refusal()
    }

    fn begin_attempt(&self) {
        // A retry must diagnose *its own* attempt. `build`, `host_tests` and `redeclared_contract`
        // each write their field only when they fail, so a clean re-measure leaves the previous
        // failure standing — which is what keeps the text alive across a rollback, and also what
        // would hand a later attempt the wrong error if it were not cleared here first.
        *self.failed_build_output.lock().unwrap() = None;
        *self.failed_test_output.lock().unwrap() = None;
        *self.failed_shape_output.lock().unwrap() = None;
    }
}

impl CoordinatorComponentModify<'_> {
    /// What the last **failed** build printed, when there was one — the compiler's and the linker's
    /// own words, unredacted. Read after the run so the tool can hand the caller the text the per-file
    /// map cannot hold.
    fn failed_build_output(&self) -> Option<String> {
        self.failed_build_output.lock().unwrap().clone()
    }

    /// What the last **failed** host test printed, or why the test leg could not run — `ctest`'s
    /// words, unredacted. Handed to the caller beside the build output, because a rejected round is
    /// diagnosed from the same two texts a person would read in the terminal.
    fn failed_test_output(&self) -> Option<String> {
        self.failed_test_output.lock().unwrap().clone()
    }

    /// Why the last **refused** answer was not the unit, in the gate's own words. Read after the run
    /// the way the build and test outputs are, so a rejection the compiler cannot explain — a source
    /// that compiled and passed while implementing nothing — still names what is wrong.
    fn failed_shape_output(&self) -> Option<String> {
        self.failed_shape_output.lock().unwrap().clone()
    }

    /// The gate's third leg, measured from the tree: `None` when the source is the unit, `Some` with
    /// the reason when it is not.
    ///
    /// **Only a refusal writes** [`Self::failed_shape_output`], exactly as the build and test fields
    /// do: the clean re-measure taken after a rollback restores the unit's own source and must not
    /// overwrite the answer whose structure explains why the round was not kept.
    fn structure_refusal(&self) -> Option<String> {
        if !self.unit {
            return None;
        }
        let ident = crate::build::idf_projects::ident_of(&self.name);
        let source = self
            .root
            .join("components")
            .join(&ident)
            .join("src")
            .join(format!("{ident}.cpp"));
        let Ok(text) = std::fs::read_to_string(&source) else {
            return None;
        };
        let refused = crate::build::idf_projects::redeclared_contract(&ident, &text);
        if let Some(why) = &refused {
            *self.failed_shape_output.lock().unwrap() = Some(why.clone());
        }
        refused
    }

    /// The repairs a fill passes through on its way to disk.
    ///
    /// The scaffold path normalises every filled C++ file before it is written (`project_creation`),
    /// and the measurement harness folds an inline class into the unit before it judges. An *edit*
    /// did neither: the bytes a component edit wrote were the model's raw reply, so the three
    /// mechanical facts Stage 7 measured (the unit's own include, `override` off an out-of-line
    /// definition, the namespace) were left to the compiler, and a source that re-declared its class
    /// was kept whenever it happened to build. This is that missing step, over the **planned** files
    /// rather than the disk, so what the gate measures is what was repaired.
    ///
    /// The fold runs before the gate's third leg reads the source ([`Self::structure_refusal`]): a structure
    /// that can be repaired mechanically is repaired here, and only an answer that is *still* not
    /// the unit after that reaches the verdict. Both halves are
    /// [`repair_filled_file`](crate::build::idf_projects::repair_filled_file), the one function the
    /// scaffold path and the harness already agree on.
    fn repaired(
        &self,
        changes: Vec<crate::build::modify_code::PlannedChange>,
    ) -> Vec<crate::build::modify_code::PlannedChange> {
        use crate::build::idf_projects as idf;

        // The header the fold moves an inline class to: the one this plan rewrites when it does, the
        // on-disk one when it does not. Folding against a stale header would move members the new
        // contract does not declare — a different unit again.
        let planned: std::collections::BTreeMap<String, String> = changes
            .iter()
            .map(|change| (change.file.clone(), change.content.clone()))
            .collect();
        let header_path = self
            .scope
            .iter()
            .find(|path| is_cxx_header(&path.to_string_lossy()))
            .cloned();
        let header = header_path.and_then(|path| {
            planned
                .get(&path.to_string_lossy().to_string())
                .cloned()
                .or_else(|| std::fs::read_to_string(path).ok())
        });
        let ident = idf::ident_of(&self.name);
        // A driver or a library component has no class of this structure, so its source is normalised
        // but never folded; a unit's is folded against the header above.
        let header = if self.unit { header.as_deref() } else { None };

        changes
            .into_iter()
            .map(|mut change| {
                change.content =
                    idf::repair_filled_file(&change.file, &change.content, &ident, header);
                change
            })
            .collect()
    }
}

/// A C++ **header**: the only file a fold can move an inline class into.
fn is_cxx_header(path: &str) -> bool {
    let lowered = path.to_ascii_lowercase();
    lowered.ends_with(".hpp") || lowered.ends_with(".h")
}

/// How many times `idf_component_edit` re-asks the model after the gate rejects its code.
///
/// One is the old behaviour: a rejected plan was discarded and the run failed — which made a
/// systematically bad habit in the model (a `static_assert` on a padded `struct`'s size) a coin flip
/// on every run. Three is a ceiling rather than a target: a normal fill lands on the first attempt,
/// and a run that cannot converge still returns the last attempt's report with the compiler's own
/// words on it, which is what the caller needs to act.
const COMPONENT_EDIT_MAX_ATTEMPTS: usize = 3;

/// Bridges `modify/code` ([`crate::build::modify_code`]) to the real LLM, build and
/// device actors.
struct CoordinatorCodeModify<'a> {
    coord: &'a CoordinatorActor,
    /// Path to build, exactly as the UI sent it (may be a subproject).
    path: String,
    platform: Option<String>,
    target: Option<String>,
}

impl CoordinatorCodeModify<'_> {
    fn build_args(&self) -> serde_json::Value {
        let mut args = serde_json::json!({ "path": self.path });
        if let Some(platform) = &self.platform {
            args["platform"] = serde_json::json!(platform);
        }
        if let Some(target) = &self.target {
            args["target"] = serde_json::json!(target);
        }
        args
    }
}

#[async_trait]
impl crate::build::modify_code::CodeModifyBackend for CoordinatorCodeModify<'_> {
    async fn plan(
        &self,
        prompt: &str,
        scope: &[std::path::PathBuf],
    ) -> Result<Option<Vec<crate::build::modify_code::PlannedChange>>, String> {
        // A free-text change may touch one file of many, so the model chooses from the scope.
        self.coord.plan_rewrites(prompt, scope, false).await
    }

    async fn build(&self) -> crate::build::autofix::ErrorsByFile {
        let started = std::time::Instant::now();
        self.coord
            .activity("build", "compile", "info", "Compiling the project…", None);
        let _ = self
            .coord
            .call_tool_json("build_build", self.build_args())
            .await;
        let errors = self.coord.build_error_diagnostics_by_file().await;
        let total: usize = errors.values().map(|v| v.len()).sum();
        if total == 0 {
            self.coord.activity(
                "build",
                "compile",
                "finished",
                format!("✓ Compiles cleanly · {}", elapsed_label(started)),
                None,
            );
        } else {
            self.coord.activity(
                "build",
                "compile",
                "error",
                format!(
                    "✗ {total} error(s) in {} file(s) · {}",
                    errors.len(),
                    elapsed_label(started)
                ),
                None,
            );
        }
        errors
    }

    async fn host_tests(&self) -> Option<bool> {
        let started = std::time::Instant::now();
        self.coord
            .activity("test", "test", "info", "Running the host tests…", None);
        let result = self
            .coord
            .call_tool_json("build_test", self.build_args())
            .await;
        let passed = result.get("success").and_then(|v| v.as_bool());
        let (line, level) = match passed {
            Some(true) => (
                format!("✓ Host tests passed · {}", elapsed_label(started)),
                "finished",
            ),
            Some(false) => (
                format!("✗ Host tests failed · {}", elapsed_label(started)),
                "error",
            ),
            None => (
                format!("Host tests reported no result · {}", elapsed_label(started)),
                "warning",
            ),
        };
        self.coord.activity("test", "test", level, line, None);
        passed
    }

    async fn target_tests(&self) -> Option<bool> {
        // The leg that decides whether a run is host-only. No board means `None`, which
        // the report turns into a caveat rather than a failure.
        let platform = self.platform.as_deref()?;
        if !self.coord.device_online(platform).await {
            self.coord.activity(
                "test",
                "test",
                "warning",
                format!("On-board tests skipped: no {platform} board connected"),
                None,
            );
            return None;
        }
        let started = std::time::Instant::now();
        self.coord.activity(
            "test",
            "test",
            "info",
            format!("Running the tests on the {platform} board…"),
            None,
        );
        let mut args = serde_json::json!({ "platform": platform });
        if let Some(target) = &self.target {
            args["target"] = serde_json::json!(target);
        }
        // `device/test` resolves, connects, uploads and runs, and reports `passed`.
        let result = self.coord.call_tool_json("device/test", args).await;
        let passed = result.get("passed").and_then(|v| v.as_bool());
        let (line, level) = match passed {
            Some(true) => (
                format!("✓ On-board tests passed · {}", elapsed_label(started)),
                "finished",
            ),
            Some(false) => (
                format!("✗ On-board tests failed · {}", elapsed_label(started)),
                "error",
            ),
            None => (
                format!(
                    "On-board tests reported no result · {}",
                    elapsed_label(started)
                ),
                "warning",
            ),
        };
        self.coord.activity("test", "test", level, line, None);
        passed
    }
}

#[async_trait]
impl Actor for CoordinatorActor {
    type Message = CoordinatorMessage;

    async fn handle(&mut self, msg: Self::Message) {
        match msg {
            CoordinatorMessage::HandleRequest {
                method,
                params,
                response_tx,
            } => {
                tracing::info!(
                    "[COORDINATOR] REQUEST received: method={}, params_keys={:?}",
                    method,
                    params
                        .as_object()
                        .map(|m| m.keys().cloned().collect::<Vec<_>>())
                        .unwrap_or_default()
                );
                let result = self.route_request(&method, params).await;
                let _ = response_tx.send(result);
            }
            CoordinatorMessage::SetFfiDeps { deps, state } => {
                self.ffi = Some(deps);
                self.ffi_state = Some(state);
                tracing::info!("Coordinator: FFI dispatch deps attached");
            }
            CoordinatorMessage::SetActivitySink { tx } => {
                self.activity_tx = Some(tx);
                tracing::info!("Coordinator: activity sink attached");
            }
            CoordinatorMessage::Shutdown => {
                tracing::info!("Coordinator: shutting down");
            }
        }
    }
}

/// Build an `LlmConfig` from a JSON object, over `base`.
///
/// Accepts both spellings a caller may use — the serde field names an entry is
/// stored with (`api_url`) and the camelCase the older LLM RPCs take (`apiUrl`)
/// — and leaves an absent field at `base`, so a partial object edits the entry
/// instead of resetting it to the defaults.
///
/// An entry is one model connection, so there is no `planning_model`/
/// `coding_model` here: a role points at an entry through the store's
/// `assignment` (`config/setAssignment`), not through a field inside one.
fn llm_config_from_rpc(
    value: &serde_json::Value,
    base: &spire_core::subsystems::llm::llm::LlmConfig,
) -> Option<spire_core::subsystems::llm::llm::LlmConfig> {
    let obj = value.as_object()?;
    let string_of = |snake: &str, camel: &str| -> Option<String> {
        obj.get(snake)
            .or_else(|| obj.get(camel))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
    };
    let u32_of = |snake: &str, camel: &str| -> Option<u32> {
        let v = obj.get(snake).or_else(|| obj.get(camel))?;
        match v {
            serde_json::Value::Number(n) => n.as_u64().map(|n| n as u32),
            other => other.as_str().and_then(|s| s.trim().parse::<u32>().ok()),
        }
    };
    let f32_of = |snake: &str, camel: &str| -> Option<f32> {
        let v = obj.get(snake).or_else(|| obj.get(camel))?;
        match v {
            serde_json::Value::Number(n) => n.as_f64().map(|n| n as f32),
            other => other.as_str().and_then(|s| s.trim().parse::<f32>().ok()),
        }
    };
    let bool_of = |snake: &str, camel: &str| -> Option<bool> {
        let v = obj.get(snake).or_else(|| obj.get(camel))?;
        match v {
            serde_json::Value::Bool(b) => Some(*b),
            other => other.as_str().map(|s| {
                matches!(
                    s.trim().to_ascii_lowercase().as_str(),
                    "true" | "1" | "yes" | "on"
                )
            }),
        }
    };

    let mut config = base.clone();
    if let Some(v) = string_of("api_url", "apiUrl") {
        config.api_url = v;
    }
    if let Some(v) = string_of("api_key", "apiKey") {
        config.api_key = v;
    }
    if let Some(v) = string_of("model", "model") {
        config.model = v;
    }
    if let Some(v) = u32_of("max_tokens", "maxTokens") {
        config.max_tokens = v;
    }
    if let Some(v) = f32_of("temperature", "temperature") {
        config.temperature = v;
    }
    if let Some(v) = bool_of("disable_thinking", "disableThinking") {
        config.disable_thinking = v;
    }
    if let Some(v) = bool_of("disable_repetition_penalties", "disableRepetitionPenalties") {
        config.disable_repetition_penalties = v;
    }
    if let Some(v) = bool_of("strict_mode", "strictMode") {
        config.strict_mode = v;
    }
    Some(config)
}

impl CoordinatorActor {
    async fn route_request(
        &mut self,
        method: &str,
        params: serde_json::Value,
    ) -> serde_json::Value {
        // project/getBuildTarget is invoked via the `tools/call` JSON-RPC
        // envelope from Swift:
        //   {"method":"tools/call","params":{"tool":"project/getBuildTarget","args":{"name":...}}}
        // Answer directly from the in-memory analysis (authoritative BuildManager
        // result) for both the bare method and the envelope form.
        let is_build_target_call = method == "project/getBuildTarget"
            || (method == "tools/call"
                && params.get("tool").and_then(|v| v.as_str()) == Some("project/getBuildTarget"));
        if is_build_target_call {
            return self.handle_project_get_build_target(method, &params).await;
        }

        // "Fix & Verify" — the autonomous compile → fix → recompile loop. It needs
        // the LLM actor, which the build manager does not own, so the coordinator
        // answers it directly. The UI reaches it through the normal `tools/call`
        // envelope; `build/autofix` also works as a raw method.
        if method == "build/autofix"
            || (method == "tools/call"
                && params.get("tool").and_then(|v| v.as_str()) == Some("build_autofix"))
        {
            let args = if method == "tools/call" {
                params
                    .get("args")
                    .cloned()
                    .unwrap_or(serde_json::Value::Null)
            } else {
                params.clone()
            };
            return self.handle_build_autofix(&args).await;
        }

        // `modify/code` — change existing code from the user's own words. It needs the
        // LLM actor too, so like Fix & Verify it is answered here rather than by the
        // build manager.
        if method == "modify/code"
            || (method == "tools/call"
                && params.get("tool").and_then(|v| v.as_str()) == Some("modify_code"))
        {
            let args = if method == "tools/call" {
                params
                    .get("args")
                    .cloned()
                    .unwrap_or(serde_json::Value::Null)
            } else {
                params.clone()
            };
            return self.handle_modify_code(&args).await;
        }

        // `idf-component/edit` — write or change one component's protocol. It lives here for the
        // same reason `modify/code` does: the planning leg needs the LLM actor.
        if method == "idf-component/edit"
            || (method == "tools/call"
                && params.get("tool").and_then(|v| v.as_str()) == Some("idf_component_edit"))
        {
            let args = if method == "tools/call" {
                params
                    .get("args")
                    .cloned()
                    .unwrap_or(serde_json::Value::Null)
            } else {
                params.clone()
            };
            return self.handle_idf_component_edit(&args).await;
        }

        // `idf-component/history` — a component's recorded edits, read straight from the graph that
        // holds them: the library's own store for the library root, the project graph otherwise.
        // It lives here (and not in the build manager) because the record does, and it needs no model:
        // the graph is the whole answer.
        if method == "idf-component/history"
            || (method == "tools/call"
                && params.get("tool").and_then(|v| v.as_str()) == Some("idf_component_history"))
        {
            let args = if method == "tools/call" {
                params
                    .get("args")
                    .cloned()
                    .unwrap_or(serde_json::Value::Null)
            } else {
                params.clone()
            };
            return self.handle_idf_component_history(&args).await;
        }

        // `idf-env/check` and `idf-env/fix` — test and then repair this machine's ESP-IDF. They are
        // named here only so the dashed method names have a home beside the other `idf-*` verbs;
        // there is no model in the loop, so both forward straight through the ToolRouter to the build
        // manager, which is exactly the path `tools/call` takes for them.
        //
        // The record verbs beside them (`idf-component/audit`, `.../repair`, `.../backfill`,
        // `.../spec`) are *not* forwarded: they read and write a component's record, and the
        // record's graph is chosen here rather than by the build manager, which only knows the open
        // project. Both spellings are answered — the dashed one the sheet sends and the tool name a
        // model asks for — so a button and a tool call read the same store.
        //
        // Provenance is decided by what the tree and the corpus hold, and asking a model what a part's
        // document is called would be inventing the record the audit exists to check. The revision
        // rides in this door because it writes the record the checks read.
        let record_tool = match method {
            "idf-component/audit" => Some("idf_component_audit"),
            "idf-component/repair" => Some("idf_component_repair"),
            "idf-component/backfill" => Some("idf_component_backfill"),
            "idf-component/spec" => Some("idf_component_spec"),
            "tools/call" => match params.get("tool").and_then(|v| v.as_str()) {
                tool @ Some(
                    "idf_component_audit"
                    | "idf_component_repair"
                    | "idf_component_backfill"
                    | "idf_component_spec",
                ) => tool,
                _ => None,
            },
            _ => None,
        };
        if let Some(tool) = record_tool {
            let args = if method == "tools/call" {
                params
                    .get("args")
                    .cloned()
                    .unwrap_or(serde_json::Value::Null)
            } else {
                params.clone()
            };
            return self.handle_idf_component_record(tool, &args).await;
        }

        // **The `createProject/*` doors through the `tools/call` envelope.** The UI sends them as
        // bare methods and the chat loop calls them by function name; answering the envelope too
        // keeps one door for all three — and keeps a model that asks through `tools/call` from
        // reaching the build manager, which advertises the names but does not handle them.
        if method == "tools/call" {
            if let Some(tool) = params.get("tool").and_then(|v| v.as_str()) {
                if tool.starts_with("createProject/") {
                    let args = params
                        .get("args")
                        .cloned()
                        .unwrap_or(serde_json::Value::Null);
                    if let Some(reply) = self.dispatch_create_project(tool, &args).await {
                        return reply;
                    }
                }
            }
        }
        if method == "idf-env/check" {
            return self.call_tool_json("idf_env_check", params.clone()).await;
        }
        if method == "idf-env/fix" {
            return self.call_tool_json("idf_env_fix", params.clone()).await;
        }

        // All rag/* RPCs route to the RAG actor (shared dispatch deps).
        if method.starts_with("rag/") {
            return self.handle_rag(method, &params).await;
        }

        match method {
            // ── App-only (FFI) methods — moved from ffi.rs so ALL routing
            // ── lives in this one router ──
            "project/open" => {
                return self.handle_project_open(&params).await;
            }
            // **Let go of the open project's store.** `project/open` claims the project's own
            // SeleneDB store (`<root>/.spire/data`) for the project graph, which takes the store's one
            // exclusive writer lock. Closing the project in the UI only reset Swift state, so that
            // handle lived until the next open — and the store could not be removed or reopened in
            // between. This is the release `closeProject` needed; a duplicate close is a no-op.
            "project/close" => {
                return self.handle_project_close().await;
            }
            // **Delete a project.** Its graph is its own store inside the project directory
            // (`<root>/.spire/data`, beside its logs and snapshots), so removing the project
            // directory takes the graph and the files in one step. The shared knowledge store and
            // the component library's store are refused.
            "project/delete" => {
                return self.handle_project_delete(&params).await;
            }
            // **Give a project directory its graph back.** A startup check finds recent projects
            // whose files survive but whose `<root>/.spire` is gone: importing rebuilds the graph
            // from the file tree instead of deleting the files.
            "project/import" => {
                return self.handle_project_import(&params).await;
            }
            "AnalyzeProject" => {
                return self.handle_analyze_project(&params).await;
            }
            "project/buildStatus" => {
                return self.handle_project_build_status(&params).await;
            }
            "project/diagnostics" => {
                return self.handle_project_diagnostics(&params).await;
            }
            "createProject/Plan" => {
                return self.handle_create_project_plan(&params).await;
            }
            "createProject/GeneratePlan" => {
                return self.handle_create_project_generate_plan(&params).await;
            }
            "createProject/Scaffold" => {
                return self.handle_create_project_scaffold(&params).await;
            }
            "createProject/Fill" => {
                return self.handle_create_project_fill(&params).await;
            }
            "createProject/GenerateSpec" => {
                return self.handle_create_project_generate_spec(&params).await;
            }
            // **The description-first flow's first step.** A description in, a design brief out —
            // before a board is chosen and long before anything is decomposed. The brief says what
            // the application has to do and stops exactly where the board step begins: it names the
            // capabilities and the units, and never a board, a resource, a driver or a wiring edge.
            "createProject/BriefApplication" => {
                return self.handle_create_project_brief_application(&params).await;
            }
            // **The chat's composition door.** The brief and the board read into a validated
            // composition — the same artifact `createProject/ParseComposition` reads, produced rather
            // than handed in. Same handler as the chat loop's `createProject/*` dispatch, so a model's
            // tool call and a caller's RPC reach one implementation.
            "createProject/ComposeApplication" => {
                return self
                    .handle_create_project_compose_application(&params)
                    .await;
            }
            // **A composition a person already wrote.** The design's one door: read a decomposition
            // out of a `composition.spire` — the same file the scaffold writes and a person edits.
            // What comes back is the spec the wizard's review step and everything after it already
            // handle: what a person approves is what is scaffolded.
            "createProject/ParseComposition" => {
                Self::handle_create_project_parse_composition(&params)
            }
            // **The same reading, saved.** `ParseComposition` is where a composition is *read* and
            // writes nothing; this is its sibling for the panel that edits a tree's own file — the one
            // parser, the same six rules, and only once the text holds together, the write. It exists
            // so that "does my edit hold?" and "does the file I saved hold?" are the same answer: a save
            // that skipped the check would leave the panel approving a file the scaffold then refuses.
            "createProject/SaveComposition" => {
                Self::handle_create_project_save_composition(&params)
            }
            // **The design a project states, read back for reading only.** The composition panel's whole
            // answer: what an application in front of the user is *made of*. It is the same reading
            // `idf_component_edit` builds a unit's Write from (`idf_projects::read_application`), so what
            // is shown is what the code is written from. It writes nothing — looking at a design is not a
            // leg that is about to write a tree — which is why it is answered here rather than through a
            // `tools/call`.
            "project/applicationDesign" => {
                return Self::handle_project_application_design(&params);
            }
            // **What a component is**, read back for reading only: the fill prose, the kind, the
            // device and the facts behind it — the component pane's whole answer, and the same spec
            // `idf_component_edit` writes. A component that predates the graph is implied from its own
            // `CMakeLists.txt`, never backfilled here: looking is not a leg that writes.
            "project/componentSpec" => {
                return self.handle_project_component_spec(&params).await;
            }
            // **What state every component of a library is in** — one read for the navigator's whole
            // list: whether a contract exists, whether the record still ratifies it, and what the last
            // edit's gate decided. The list is the tree's, so a component nobody has written yet still
            // gets a row, and the read stores nothing — the same rule as the spec door beside it.
            "project/componentStatus" => {
                return self.handle_project_component_status(&params).await;
            }
            "createProject/RepairFromBuild" => {
                return self.handle_create_project_repair_from_build(&params).await;
            }
            // **Did the composition land, and does the decision behind it still stand?** The design's
            // framework and components against the sources the fill actually wrote — structural, because a
            // fill that ignored the design still *compiles*, so nothing else would notice — and, beside
            // it, the freshness of the record the design was accepted with, which only the graph can
            // answer. The second is never a failure of the first: see `handle_verify_application`.
            "createProject/VerifyApplication" => {
                return self.handle_verify_application(&params).await;
            }
            // **What the composition actually needs.** The scaffold pinned the board's BSP before the
            // composition existed; this corrects the manifest against the sources the fill wrote, so a
            // composition that reaches for no board support pins none — and its first build is the
            // framework and the library rather than the board's whole peripheral stack.
            "createProject/FinalizeManifest" => Self::finalize_manifest(&params),
            // **A composition in, a compiled application out.** The three legs a composition needs to
            // become something that builds — the design against the tree, the manifest settled from
            // it, and the build with the repair loop — in the one order they belong in. It exists
            // because the *order* was knowledge a caller had to have; see `handle_build_composition`
            // for what it refuses and why a tree that does not match its design is not built.
            "createProject/BuildComposition" => {
                return self.handle_build_composition(&params).await;
            }
            "createProject/GenerateCode" => {
                return self.handle_create_project_generate_code(&params).await;
            }
            "createProject/ExecutePlan" => {
                return self.handle_create_project_execute_plan(&params).await;
            }
            "createProject/ExecuteStep" => {
                return self.handle_create_project_execute_step(&params).await;
            }
            // ── Chat methods ──
            "chat/getActive" => {
                let (tx, rx) = tokio::sync::oneshot::channel();
                if self
                    .chat_tx
                    .send(ChatMessage::GetActive { reply_to: tx })
                    .await
                    .is_err()
                {
                    return serde_json::json!({"error": "Chat actor not available"});
                }
                match rx.await {
                    Ok(Some(dialog)) => {
                        serde_json::to_value(dialog).unwrap_or(serde_json::Value::Null)
                    }
                    Ok(None) => serde_json::Value::Null,
                    Err(_) => serde_json::json!({"error": "Chat actor response error"}),
                }
            }
            "chat/getHistory" => {
                let (tx, rx) = tokio::sync::oneshot::channel();
                if self
                    .chat_tx
                    .send(ChatMessage::GetHistory { reply_to: tx })
                    .await
                    .is_err()
                {
                    return serde_json::json!({"error": "Chat actor not available"});
                }
                match rx.await {
                    Ok(dialogs) => serde_json::to_value(dialogs).unwrap_or(serde_json::json!([])),
                    Err(_) => serde_json::json!({"error": "Chat actor response error"}),
                }
            }
            "chat/append" => {
                let chat_id = params
                    .get("chatId")
                    .and_then(|v| v.as_str())
                    .unwrap_or("default");
                let content = params.get("content").and_then(|v| v.as_str()).unwrap_or("");
                let role = params
                    .get("options")
                    .and_then(|o| o.get("role"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("assistant");
                let widget = params.get("options").and_then(|o| o.get("widget")).cloned();
                let (tx, rx) = tokio::sync::oneshot::channel();
                if self
                    .chat_tx
                    .send(ChatMessage::Append {
                        chat_id: chat_id.to_string(),
                        content: content.to_string(),
                        role: role.to_string(),
                        widget,
                        reply_to: tx,
                    })
                    .await
                    .is_err()
                {
                    return serde_json::json!({"error": "Chat actor not available"});
                }
                match rx.await {
                    Ok(Ok(msg)) => serde_json::to_value(msg).unwrap_or(serde_json::Value::Null),
                    Ok(Err(e)) => serde_json::json!({"error": e.to_string()}),
                    Err(_) => serde_json::json!({"error": "Chat actor response error"}),
                }
            }
            "chat/clear" => {
                let chat_id = params
                    .get("chatId")
                    .and_then(|v| v.as_str())
                    .unwrap_or("default");
                let (tx, rx) = tokio::sync::oneshot::channel();
                if self
                    .chat_tx
                    .send(ChatMessage::Clear {
                        chat_id: chat_id.to_string(),
                        reply_to: tx,
                    })
                    .await
                    .is_err()
                {
                    return serde_json::json!({"error": "Chat actor not available"});
                }
                match rx.await {
                    Ok(Ok(())) => serde_json::json!({"success": true}),
                    Ok(Err(e)) => serde_json::json!({"error": e.to_string()}),
                    Err(_) => serde_json::json!({"error": "Chat actor response error"}),
                }
            }
            "chat/setTitle" => {
                let chat_id = params
                    .get("chatId")
                    .and_then(|v| v.as_str())
                    .unwrap_or("default");
                let title = params.get("title").and_then(|v| v.as_str()).unwrap_or("");
                let (tx, rx) = tokio::sync::oneshot::channel();
                if self
                    .chat_tx
                    .send(ChatMessage::SetTitle {
                        chat_id: chat_id.to_string(),
                        title: title.to_string(),
                        reply_to: tx,
                    })
                    .await
                    .is_err()
                {
                    return serde_json::json!({"error": "Chat actor not available"});
                }
                match rx.await {
                    Ok(Ok(())) => serde_json::json!({"success": true}),
                    Ok(Err(e)) => serde_json::json!({"error": e.to_string()}),
                    Err(_) => serde_json::json!({"error": "Chat actor response error"}),
                }
            }

            // ── spec-design methods (free-form AppSpec design step) ──
            "spec-design/start" => {
                return self.handle_spec_design_start(&params).await;
            }
            "spec-design/convert" => {
                return self.handle_spec_design_convert(&params).await;
            }
            "spec-design/accept" => {
                return self.handle_spec_design_accept(&params).await;
            }
            "spec-design/reopen" => {
                return self.handle_spec_design_reopen(&params).await;
            }
            "spec-design/state" => {
                return self.handle_spec_design_state(&params).await;
            }

            // ── Tool methods ──
            "tools/list" => {
                let (tx, rx) = tokio::sync::oneshot::channel();
                if self
                    .tools_tx
                    .send(ToolsMessage::ListTools { reply_to: tx })
                    .await
                    .is_err()
                {
                    return serde_json::json!({"error": "Tools actor not available"});
                }
                match rx.await {
                    Ok(tools) => serde_json::to_value(tools).unwrap_or(serde_json::json!([])),
                    Err(_) => serde_json::json!({"error": "Tools actor response error"}),
                }
            }
            "tools/call" => {
                let tool = params.get("tool").and_then(|v| v.as_str()).unwrap_or("");
                let args = params
                    .get("args")
                    .cloned()
                    .unwrap_or(serde_json::Value::Null);

                // Emit tool/start event
                let tool_call_id = format!(
                    "call_direct_{}",
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_nanos())
                        .unwrap_or(0)
                );
                self.send_tool_event(
                    "start",
                    &serde_json::json!({
                        "tool_name": tool,
                        "args": args,
                        "tool_call_id": tool_call_id,
                        "timestamp": chrono::Utc::now().to_rfc3339(),
                    }),
                )
                .await;

                let start = std::time::Instant::now();
                let result = self.call_tool_json(tool, args.clone()).await;
                let duration_ms = start.elapsed().as_millis() as u64;

                if result.get("error").is_some() {
                    self.send_tool_event(
                        "error",
                        &serde_json::json!({
                            "tool_name": tool,
                            "error": result["error"],
                            "duration_ms": duration_ms,
                            "tool_call_id": tool_call_id,
                        }),
                    )
                    .await;
                } else {
                    self.send_tool_event(
                        "result",
                        &serde_json::json!({
                            "tool_name": tool,
                            "result": result,
                            "duration_ms": duration_ms,
                            "tool_call_id": tool_call_id,
                        }),
                    )
                    .await;
                }

                result
            }

            // ── MCP Client methods ──
            "mcp/listServers" | "mcp/servers" => {
                let (tx, rx) = tokio::sync::oneshot::channel();
                if self
                    .mcp_client_tx
                    .send(McpClientMessage::GetServerDetails { reply_to: tx })
                    .await
                    .is_err()
                {
                    return serde_json::json!({"error": "MCP client actor not available"});
                }
                match rx.await {
                    Ok(details) => serde_json::to_value(details).unwrap_or(serde_json::json!([])),
                    Err(_) => serde_json::json!({"error": "MCP client actor response error"}),
                }
            }

            "mcp/loadConfig" => {
                let (tx, rx) = tokio::sync::oneshot::channel();
                if self
                    .memory_graph_tx
                    .send(MemoryGraphMessage::GetMcpConfig { reply_to: tx })
                    .await
                    .is_err()
                {
                    return serde_json::json!({"error": "Memory graph actor not available"});
                }
                match rx.await {
                    Ok(Ok(servers)) => {
                        let count = servers.len();
                        let configs: Vec<spire_core::mcp::client::McpServerConfig> = servers
                            .into_iter()
                            .filter_map(|entry| {
                                let transport = if let Some(url) = entry.url {
                                    spire_core::mcp::client::TransportConfig::Http {
                                        url,
                                        headers: entry.headers.unwrap_or_default(),
                                    }
                                } else {
                                    let command = entry.command?;
                                    spire_core::mcp::client::TransportConfig::Stdio {
                                        command,
                                        args: entry.args,
                                        env: entry.env.unwrap_or_default(),
                                    }
                                };
                                Some(spire_core::mcp::client::McpServerConfig {
                                    name: entry.name,
                                    transport,
                                    autostart: entry.autostart,
                                    build_type: None,
                                })
                            })
                            .collect();
                        let configs = Self::with_device_mcp_configs(configs);

                        let (tx2, rx2) = tokio::sync::oneshot::channel();
                        if self
                            .mcp_client_tx
                            .send(McpClientMessage::LoadConfigFromGraph {
                                servers: configs,
                                reply_to: tx2,
                            })
                            .await
                            .is_err()
                        {
                            return serde_json::json!({"error": "MCP client actor not available"});
                        }
                        let _ = rx2.await;
                        serde_json::json!({"success": true, "serverCount": count})
                    }
                    Ok(Err(e)) => serde_json::json!({"error": e.to_string()}),
                    Err(_) => serde_json::json!({"error": "Memory graph actor response error"}),
                }
            }
            "mcp/connectAll" => {
                let (tx, rx) = tokio::sync::oneshot::channel();
                if self
                    .mcp_client_tx
                    .send(McpClientMessage::ConnectAll { reply_to: tx })
                    .await
                    .is_err()
                {
                    return serde_json::json!({"error": "MCP client actor not available"});
                }
                match rx.await {
                    Ok(Ok(())) => serde_json::json!({"success": true}),
                    Ok(Err(e)) => serde_json::json!({"error": e.to_string()}),
                    Err(_) => serde_json::json!({"error": "MCP client actor response error"}),
                }
            }
            "mcp/connect" => {
                let server_name = params
                    .get("serverName")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let (tx, rx) = tokio::sync::oneshot::channel();
                if self
                    .mcp_client_tx
                    .send(McpClientMessage::Connect {
                        server_name: server_name.to_string(),
                        reply_to: tx,
                    })
                    .await
                    .is_err()
                {
                    return serde_json::json!({"error": "MCP client actor not available"});
                }
                match rx.await {
                    Ok(Ok(())) => serde_json::json!({"success": true}),
                    Ok(Err(e)) => serde_json::json!({"error": e.to_string()}),
                    Err(_) => serde_json::json!({"error": "MCP client actor response error"}),
                }
            }
            "mcp/disconnect" => {
                let server_name = params
                    .get("serverName")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let (tx, rx) = tokio::sync::oneshot::channel();
                if self
                    .mcp_client_tx
                    .send(McpClientMessage::Disconnect {
                        server_name: server_name.to_string(),
                        reply_to: tx,
                    })
                    .await
                    .is_err()
                {
                    return serde_json::json!({"error": "MCP client actor not available"});
                }
                match rx.await {
                    Ok(Ok(())) => serde_json::json!({"success": true}),
                    Ok(Err(e)) => serde_json::json!({"error": e.to_string()}),
                    Err(_) => serde_json::json!({"error": "MCP client actor response error"}),
                }
            }
            // ── Device (on-hardware) servers — one per platform with `device:` ──
            "device/status" | "device/list" => {
                return self.handle_device_status().await;
            }
            "device/connect" => {
                let platform_id = params
                    .get("platform")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if platform_id.is_empty() {
                    return serde_json::json!({"error": "Missing platform"});
                }
                let server_name = format!("device-{platform_id}");
                let (tx, rx) = tokio::sync::oneshot::channel();
                if self
                    .mcp_client_tx
                    .send(McpClientMessage::Connect {
                        server_name: server_name.clone(),
                        reply_to: tx,
                    })
                    .await
                    .is_err()
                {
                    return serde_json::json!({"error": "MCP client actor not available"});
                }
                match rx.await {
                    Ok(Ok(())) => serde_json::json!({"success": true, "server": server_name}),
                    Ok(Err(e)) => serde_json::json!({"error": e.to_string()}),
                    Err(_) => serde_json::json!({"error": "MCP client actor response error"}),
                }
            }
            // ── Deploy a test binary to a board and run it there ─────────────
            "device/test" => {
                return self.handle_device_test(&params).await;
            }
            "device/deploy" => {
                return self.handle_device_deploy(&params).await;
            }
            // ── M4: run → fix → rebuild → re-run, bounded and revert-safe ────
            "device/fix_test" | "device/fixTest" => {
                return self.handle_device_fix_test(&params).await;
            }
            // ── M5: trap control, passed through to the board ────────────────
            //
            // `device/procs` rather than `device/status`: `device/status` is Spire's own listing of
            // the *boards* it knows, and the board's `status` is about the processes running on one
            // of them. Two questions, and a name that answered both would be the confusing one.
            "device/run" => {
                return self.handle_device_tool("run", &params).await;
            }
            "device/start" => {
                return self.handle_device_tool("start", &params).await;
            }
            "device/stop" => {
                return self.handle_device_tool("stop", &params).await;
            }
            "device/procs" => {
                return self.handle_device_tool("status", &params).await;
            }
            "device/logs" => {
                return self.handle_device_tool("logs", &params).await;
            }
            "mcp/disconnectAll" => {
                let (tx, rx) = tokio::sync::oneshot::channel();
                if self
                    .mcp_client_tx
                    .send(McpClientMessage::DisconnectAll { reply_to: tx })
                    .await
                    .is_err()
                {
                    return serde_json::json!({"error": "MCP client actor not available"});
                }
                match rx.await {
                    Ok(Ok(())) => serde_json::json!({"success": true}),
                    Ok(Err(e)) => serde_json::json!({"error": e.to_string()}),
                    Err(_) => serde_json::json!({"error": "MCP client actor response error"}),
                }
            }
            "mcp/listServerTools" | "mcp/getTools" => {
                let server_name = params
                    .get("serverName")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let (tx, rx) = tokio::sync::oneshot::channel();
                if self
                    .mcp_client_tx
                    .send(McpClientMessage::GetTools {
                        server_name: server_name.to_string(),
                        reply_to: tx,
                    })
                    .await
                    .is_err()
                {
                    return serde_json::json!({"error": "MCP client actor not available"});
                }
                match rx.await {
                    Ok(Some(tools)) => serde_json::to_value(tools).unwrap_or(serde_json::json!([])),
                    Ok(None) => serde_json::json!([]),
                    Err(_) => serde_json::json!({"error": "MCP client actor response error"}),
                }
            }
            "mcp/setInternalTools" => {
                let tools: Vec<rust_mcp_sdk::schema::Tool> = params
                    .get("tools")
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .unwrap_or_default();
                let (tx, rx) = tokio::sync::oneshot::channel();
                if self
                    .mcp_client_tx
                    .send(McpClientMessage::SetInternalTools {
                        tools,
                        reply_to: tx,
                    })
                    .await
                    .is_err()
                {
                    return serde_json::json!({"error": "MCP client actor not available"});
                }
                match rx.await {
                    Ok(Ok(())) => serde_json::json!({"success": true}),
                    Ok(Err(e)) => serde_json::json!({"error": e.to_string()}),
                    Err(_) => serde_json::json!({"error": "MCP client actor response error"}),
                }
            }
            "mcp/callTool" => {
                let server_name = params
                    .get("serverName")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let tool_name = params
                    .get("toolName")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let arguments = params.get("arguments").and_then(|v| v.as_object()).cloned();
                let (tx, rx) = tokio::sync::oneshot::channel();
                if self
                    .mcp_client_tx
                    .send(McpClientMessage::CallTool {
                        server_name: server_name.to_string(),
                        tool_name: tool_name.to_string(),
                        arguments,
                        reply_to: tx,
                    })
                    .await
                    .is_err()
                {
                    return serde_json::json!({"error": "MCP client actor not available"});
                }
                match rx.await {
                    Ok(Ok(result)) => serde_json::to_value(result)
                        .unwrap_or(serde_json::json!({"error": "serialization error"})),
                    Ok(Err(e)) => serde_json::json!({"error": e.to_string()}),
                    Err(_) => serde_json::json!({"error": "MCP client actor response error"}),
                }
            }

            // ── LLM methods ──
            "llm/complete" => {
                tracing::info!("[COORDINATOR] llm/complete called");
                // Extract the prompt (either explicit `prompt` param, or the last user message from `messages`)
                let mut prompt = params
                    .get("prompt")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let prompt_source;
                if prompt.is_empty() {
                    // Fallback: extract the last user message from the messages array
                    prompt_source = "messages fallback";
                    if let Some(messages) = params.get("messages").and_then(|v| v.as_array()) {
                        for msg in messages.iter().rev() {
                            if msg.get("role").and_then(|r| r.as_str()) == Some("user") {
                                if let Some(content) = msg.get("content").and_then(|c| c.as_str()) {
                                    prompt = content.to_string();
                                    break;
                                }
                            }
                        }
                    }
                } else {
                    prompt_source = "explicit prompt param";
                }
                tracing::info!(
                    "[COORDINATOR] PROMPT extracted (source={}): \"{}\"",
                    prompt_source,
                    &prompt.chars().take(200).collect::<String>()
                );

                // Step 0: Route through the IntentRouterActor to determine the handler.
                tracing::info!(
                    "[COORDINATOR] → INTENT_ROUTER: sending RouteQuery (query=\"{}\")",
                    &prompt.chars().take(100).collect::<String>()
                );
                // The intent the router matched while asking for chat, when there was one. The
                // fall-through below is the only place a chat-structured intent can carry discipline,
                // so it has to survive the routing match.
                let mut chat_intent: Option<String> = None;
                let (intent_tx, intent_rx) = tokio::sync::oneshot::channel();
                if self
                    .intent_router_tx
                    .send(IntentRouterMessage::RouteQuery {
                        query: prompt.to_string(),
                        reply_to: intent_tx,
                    })
                    .await
                    .is_err()
                {
                    tracing::warn!(
                        "[COORDINATOR] IntentRouterActor not available, falling through to LLM"
                    );
                } else if let Ok(route_result) = intent_rx.await {
                    tracing::info!("[COORDINATOR] ← INTENT RESULT: {:?}", route_result);
                    match route_result {
                        RouteResult::Build {
                            intent_name,
                            confidence,
                            ref parameters,
                        } => {
                            tracing::info!("[COORDINATOR] INTENT → project/build (intent={}, confidence={}, parameters={:?})", intent_name, confidence, parameters);

                            // Extract scope from the query parameter to pass to the meta build tool
                            let query = parameters.get("query").map(|s| s.as_str()).unwrap_or("");
                            let scope = if query.eq_ignore_ascii_case("build all")
                                || query.eq_ignore_ascii_case("build")
                                || query.is_empty()
                            {
                                None // defaults to "all" in project/build
                            } else {
                                // extract the scope after "build " (None → all)
                                query.strip_prefix("build ").map(|rest| rest.to_string())
                            };

                            let mut build_args = serde_json::Map::new();
                            if let Some(ref s) = scope {
                                build_args.insert(
                                    "scope".to_string(),
                                    serde_json::Value::String(s.clone()),
                                );
                            }
                            if let Some(mode) = parameters.get("mode").map(|s| s.as_str()) {
                                build_args.insert(
                                    "mode".to_string(),
                                    serde_json::Value::String(mode.to_string()),
                                );
                            }

                            tracing::info!("[COORDINATOR] → TOOL_ROUTER: project/build (scope={:?}, args={:?})", scope, build_args);
                            let (build_tx, build_rx) = tokio::sync::oneshot::channel();
                            match self
                                .tool_router_tx
                                .send(ToolRouterMessage::CallTool {
                                    tool_name: "project/build".to_string(),
                                    args: serde_json::Value::Object(build_args),
                                    reply_to: build_tx,
                                })
                                .await
                            {
                                Ok(()) => {
                                    tracing::info!(
                                        "[COORDINATOR] ← TOOL_ROUTER: waiting for build result"
                                    );
                                    return match build_rx.await {
                                        Ok(Ok(result)) => {
                                            // Format build result as a concise text summary instead of raw JSON.
                                            // The detailed build info is already shown via the build-list widget.
                                            let success = result
                                                .get("success")
                                                .and_then(|v| v.as_bool())
                                                .unwrap_or(false);
                                            let duration = result
                                                .get("duration_secs")
                                                .and_then(|v| v.as_f64())
                                                .unwrap_or(0.0);
                                            let systems =
                                                result.get("systems").and_then(|v| v.as_array());
                                            let count = systems.map(|a| a.len()).unwrap_or(0);
                                            let summary = if success {
                                                format!("✅ Build completed successfully — {} system(s) in {:.1}s", count, duration)
                                            } else {
                                                "⚠️ Build finished with failures — see build list above for details".to_string()
                                            };
                                            serde_json::json!({"content": summary})
                                        }
                                        Ok(Err(e)) => {
                                            serde_json::json!({"error": format!("Build failed: {}", e)})
                                        }
                                        Err(e) => {
                                            serde_json::json!({"error": format!("Build tool response error: {}", e)})
                                        }
                                    };
                                }
                                Err(e) => {
                                    return serde_json::json!({"error": format!("ToolRouter not available: {}", e)});
                                }
                            }
                        }
                        RouteResult::StateBlocked {
                            intent_name,
                            confidence,
                            ref missing_states,
                        } => {
                            let missing = missing_states.join(", ");
                            tracing::info!("[COORDINATOR] ← INTENT: StateBlocked (intent={}, confidence={}, missing=[{}]) — returning blocked message", intent_name, confidence, missing);
                            return serde_json::json!({
                                "content": format!("⚠️ Cannot run **{}** — required state not ready: **{}**\n\nTry running a project sync first.", intent_name, missing)
                            });
                        }
                        RouteResult::NeedsApproval {
                            intent_name,
                            confidence,
                        } => {
                            tracing::info!("[COORDINATOR] ← INTENT: NeedsApproval (intent={}, confidence={}) — falling to prompt handler", intent_name, confidence);
                        }
                        RouteResult::Plan {
                            intent_name,
                            confidence,
                            ref parameters,
                        } => {
                            tracing::info!("[COORDINATOR] ← INTENT: Plan (intent={}, confidence={}, params={:?}) — dispatching to PlanOrchestrator", intent_name, confidence, parameters);
                            let goal = parameters.get("query").cloned().unwrap_or_else(|| {
                                params
                                    .get("prompt")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("")
                                    .to_string()
                            });
                            // Determine modification scope from parameters, if present:
                            //   scope = "project" → project-level (Level 1)
                            //   scope = "subproject" + scope_path = "<dir>" → subproject-level (Level 2)
                            let scope = parameters
                                .get("scope")
                                .map(|s| s.as_str())
                                .filter(|s| !s.is_empty())
                                .and_then(|s| match s {
                                    "project" => Some(crate::subsystems::planning::plan_orchestrator::ModificationScope::Project),
                                    "subproject" => parameters
                                        .get("scope_path")
                                        .map(|p| crate::subsystems::planning::plan_orchestrator::ModificationScope::Subproject {
                                            path: p.clone(),
                                        }),
                                    _ => None,
                                });
                            let (tx, rx) = tokio::sync::oneshot::channel();
                            if self
                                .plan_orchestrator_tx
                                .send(PlanOrchestratorMessage::CreatePlan {
                                    goal: goal.clone(),
                                    intent_name: Some(intent_name.clone()),
                                    parameters: parameters.clone(),
                                    scope,
                                    workspace_root: None,
                                    reply_to: tx,
                                })
                                .await
                                .is_err()
                            {
                                return serde_json::json!({"error": "PlanOrchestrator not available"});
                            }
                            match rx.await {
                                Ok(Ok(plan)) => {
                                    return serde_json::json!({
                                        "content": format!("📋 **Plan created:** {} — {} steps. Review and approve to begin.", plan.goal, plan.total_steps)
                                    });
                                }
                                Ok(Err(e)) => {
                                    return serde_json::json!({"error": format!("Plan creation failed: {}", e)});
                                }
                                Err(e) => {
                                    return serde_json::json!({"error": format!("PlanOrchestrator response error: {}", e)});
                                }
                            }
                        }
                        RouteResult::Chat { intent_name } => {
                            tracing::info!(
                                "[COORDINATOR] ← INTENT: Chat (intent={:?}) — proceeding to LLM fall-through",
                                intent_name
                            );
                            chat_intent = intent_name;
                        }
                    }
                }

                // ── Fall through LLM flow ──
                tracing::info!("[COORDINATOR] FALL-THROUGH LLM: gathering chat history and tools");
                let chat_history = {
                    let (tx, rx) = tokio::sync::oneshot::channel();
                    if self
                        .chat_tx
                        .send(ChatMessage::GetActive { reply_to: tx })
                        .await
                        .is_err()
                    {
                        tracing::warn!("[COORDINATOR] Chat actor not available for history");
                        None
                    } else {
                        let hist = rx.await.ok().flatten();
                        tracing::info!(
                            "[COORDINATOR] Chat history: {} has {} messages",
                            hist.as_ref().map(|d| d.id.as_str()).unwrap_or("none"),
                            hist.as_ref().map(|d| d.messages.len()).unwrap_or(0)
                        );
                        hist
                    }
                };

                // An **authoring** flow spans turns. "Add board…" sends "capture a board", the model
                // asks which board, and the answer names no intent pattern — so the discipline is
                // remembered rather than re-detected. It ends when the flow completes, when another
                // named intent claims a turn, or on a cancel. `capture_in_progress` is the generic
                // "a capture is open" gate (it narrows the tools and draws the step lines);
                // `chip_capture_in_progress` says *which* capture; `component_flow` is the sibling
                // for the component flow, which writes a library component rather than a platform
                // entry — and which remembers the component it is about, see [`ComponentFlow`].
                let leaving_capture = ["cancel", "never mind", "nevermind", "forget it"]
                    .iter()
                    .any(|word| prompt.to_lowercase().contains(word));
                if leaving_capture {
                    self.capture_in_progress = false;
                    self.chip_capture_in_progress = false;
                    self.capture_snapshot = None;
                    self.component_flow = None;
                    self.application_flow = None;
                } else if chat_intent.as_deref() == Some("board/capture") {
                    self.capture_in_progress = true;
                    self.chip_capture_in_progress = false;
                    // A matched capture is the flow **starting**: every stage of it is `Pending`,
                    // whatever an earlier capture left behind, so the stepper opens clean.
                    self.capture_snapshot = Some(CaptureSnapshot::pending(CaptureFlow::Board));
                    self.component_flow = None;
                    self.application_flow = None;
                } else if chat_intent.as_deref() == Some("chip/capture") {
                    self.capture_in_progress = true;
                    self.chip_capture_in_progress = true;
                    self.capture_snapshot = Some(CaptureSnapshot::pending(CaptureFlow::Chip));
                    self.component_flow = None;
                    self.application_flow = None;
                } else if chat_intent.as_deref() == Some("component/create") {
                    self.capture_in_progress = false;
                    self.chip_capture_in_progress = false;
                    self.capture_snapshot = None;
                    // A matched create is the flow **starting**, so whatever an earlier one had
                    // filled is behind it: the stage goes back to `Adding` rather than staying
                    // `Filling` on a component this sentence did not name.
                    self.component_flow = Some(ComponentFlow::Adding);
                    self.application_flow = None;
                } else if chat_intent.as_deref() == Some("application/create") {
                    self.capture_in_progress = false;
                    self.chip_capture_in_progress = false;
                    self.capture_snapshot = None;
                    self.component_flow = None;
                    // A matched application create is the flow **starting**: the description is what
                    // this turn is looking for, so the stage is `Describing` even if an earlier
                    // application left a brief behind.
                    self.application_flow = Some(ApplicationFlow::Describing);
                } else if chat_intent.is_some() {
                    // A different named intent is the user leaving the authoring flow.
                    self.capture_in_progress = false;
                    self.chip_capture_in_progress = false;
                    self.capture_snapshot = None;
                    self.component_flow = None;
                    self.application_flow = None;
                }
                let capture_turn = chat_intent.as_deref() == Some("board/capture")
                    || chat_intent.as_deref() == Some("chip/capture")
                    || self.capture_in_progress;
                // Which capture this turn belongs to. A fresh `chip/capture` match is a chip
                // capture; otherwise the remembered kind decides, so a continuation turn keeps
                // the guidance it started with.
                let chip_capture =
                    chat_intent.as_deref() == Some("chip/capture") || self.chip_capture_in_progress;
                // The component flow is its own gate rather than a third `capture` kind: it narrows
                // to different tools (`idf_add_component`, not `platform/write`) and completes on a
                // different artifact (a component's files, not a board or chip YAML). The snapshot is
                // what this turn reads: a fresh match has just opened `Adding`, a continuation turn
                // carries whatever the add left behind.
                let component_flow = self.component_flow.clone();
                let component_turn =
                    chat_intent.as_deref() == Some("component/create") || component_flow.is_some();
                // The application flow is its own gate too: it narrows to the compose doors and
                // completes on a **composition**, which is neither a platform entry nor a component.
                // The snapshot is what this turn reads; a fresh match has just opened `Describing`.
                let application_flow = self.application_flow;
                let application_turn = chat_intent.as_deref() == Some("application/create")
                    || application_flow.is_some();

                let tools = {
                    let (tx, rx) = tokio::sync::oneshot::channel();
                    if self
                        .tools_tx
                        .send(ToolsMessage::ListTools { reply_to: tx })
                        .await
                        .is_err()
                    {
                        tracing::warn!("[COORDINATOR] Tools actor not available");
                        vec![]
                    } else {
                        let t = rx.await.unwrap_or_default();
                        tracing::info!("[COORDINATOR] Tools loaded: {} tools available", t.len());
                        if !t.is_empty() {
                            tracing::info!(
                                "[COORDINATOR] Tool names: {:?}",
                                t.iter().map(|ti| &ti.name).collect::<Vec<_>>()
                            );
                        }
                        t
                    }
                };

                // The router chose the intent; the tool surface is the other half of that
                // decision. A capture gets the workflow's tools only — handing it the whole
                // agent belt turned "capture a board" into eight rounds of browsing the local
                // repository, and the capture loop was never reached.
                let tools = if component_turn {
                    let narrowed = Self::component_create_tool_surface(tools);
                    tracing::info!(
                        "[COORDINATOR] component/create: narrowed tools to {}: {:?}",
                        narrowed.len(),
                        narrowed.iter().map(|ti| &ti.name).collect::<Vec<_>>()
                    );
                    narrowed
                } else if capture_turn {
                    let narrowed = Self::capture_tool_surface(tools);
                    tracing::info!(
                        "[COORDINATOR] {}: narrowed tools to {}: {:?}",
                        if chip_capture {
                            "chip/capture"
                        } else {
                            "board/capture"
                        },
                        narrowed.len(),
                        narrowed.iter().map(|ti| &ti.name).collect::<Vec<_>>()
                    );
                    narrowed
                } else if application_turn {
                    let narrowed = Self::application_create_tool_surface(tools);
                    tracing::info!(
                        "[COORDINATOR] application/create: narrowed tools to {}: {:?}",
                        narrowed.len(),
                        narrowed.iter().map(|ti| &ti.name).collect::<Vec<_>>()
                    );
                    narrowed
                } else {
                    tools
                };

                let mut system_msg = "You are a helpful AI assistant. When you need to use a tool, respond using the native function-calling mechanism (tool_calls) provided by the API — do not describe tool calls in plain text.".to_string();
                // A chat-structured intent asks for chat *and* a discipline: `board/capture`,
                // `chip/capture` and `component/create` are the reason the router reports which
                // intent matched. The guidance is the workflow — research, decide, write, report —
                // and the honesty rules that stop invented facts. Captures author the platform
                // catalogue; a component create authors a library component.
                if component_turn {
                    system_msg.push_str("\n\n");
                    // The stage decides the discipline. `Adding` is the door that asks what to
                    // build; `Filling` states the component the add reported, because the sentence
                    // that opens the fill ("yes please") names nothing; `Auditing` states the
                    // component the *fill* left, because the gate has spoken and what is left is
                    // what its record says.
                    match component_flow.as_ref() {
                        Some(ComponentFlow::Filling { name, kind, root }) => system_msg.push_str(
                            &crate::actors::platform_tools::component_fill_guidance(
                                name, kind, root,
                            ),
                        ),
                        Some(ComponentFlow::Auditing { name, kind, root }) => system_msg.push_str(
                            &crate::actors::platform_tools::component_audit_guidance(
                                name, kind, root,
                            ),
                        ),
                        _ => system_msg
                            .push_str(crate::actors::platform_tools::COMPONENT_CREATE_GUIDANCE),
                    }
                } else if capture_turn {
                    system_msg.push_str("\n\n");
                    system_msg.push_str(&if chip_capture {
                        crate::actors::platform_tools::chip_capture_guidance()
                    } else {
                        crate::actors::platform_tools::board_capture_guidance()
                    });
                } else if application_turn {
                    system_msg.push_str("\n\n");
                    system_msg.push_str(crate::actors::platform_tools::APPLICATION_CREATE_GUIDANCE);
                    // The stage decides what the turn is *for*: the description before a brief is
                    // back, the composition after it. Stated beside the guidance because the
                    // sentence that opens the second stage ("yes, that's right") names nothing —
                    // and because a model handed both doors will happily read a second brief.
                    if application_flow == Some(ApplicationFlow::Briefed) {
                        system_msg.push_str(
                            "\n\n### The brief is decided\n\n\
                             `createProject/BriefApplication` has answered, so the reading is already \
                             in this conversation. Call `createProject/ComposeApplication` with that \
                             `brief` object **verbatim** and the board the person named, then report \
                             the composition it returns. Do not read the description into a second \
                             brief.",
                        );
                    }
                }

                let mut messages: Vec<spire_core::subsystems::chat::chat::ChatMessageData> =
                    Vec::new();
                messages.push(spire_core::subsystems::chat::chat::ChatMessageData {
                    id: "sys-tools".to_string(),
                    role: "system".to_string(),
                    content: system_msg,
                    timestamp: chrono::Utc::now().to_rfc3339(),
                    widget: None,
                });

                if let Some(ref dialog) = chat_history {
                    for msg in &dialog.messages {
                        if msg.role != "system" {
                            messages.push(msg.clone());
                        }
                    }
                }

                let has_user_prompt = messages
                    .last()
                    .map(|m| m.role == "user" && m.content == prompt)
                    .unwrap_or(false);

                if !has_user_prompt {
                    messages.push(spire_core::subsystems::chat::chat::ChatMessageData {
                        id: "user-prompt".to_string(),
                        role: "user".to_string(),
                        content: prompt.to_string(),
                        timestamp: chrono::Utc::now().to_rfc3339(),
                        widget: None,
                    });
                }

                tracing::info!("[COORDINATOR] FALL-THROUGH: built messages array with {} msgs (has_user_prompt={}), {} tools",
                    messages.len(), has_user_prompt, tools.len());
                for (i, m) in messages.iter().enumerate() {
                    tracing::info!(
                        "[COORDINATOR]   message[{}]: role={}, id={}, content_len={}",
                        i,
                        m.role,
                        m.id,
                        m.content.len()
                    );
                }

                // ── Agentic tool loop ──
                // Each round hands the model the previous round's tool results and
                // *keeps the tools available*, so a multi-step workflow (board
                // capture is validate → write → validate → write → reload) can
                // finish inside one RPC. The model ends the loop by answering with
                // no tool call. Previously a single follow-up went out via
                // `CompleteWithMessages` (no tools), so any second-step tool call
                // came back as plain-text DSML markup that nothing executed.
                const MAX_TOOL_ROUNDS: usize = 8;
                let max_tool_rounds = if component_turn {
                    COMPONENT_CREATE_TOOL_ROUNDS
                } else if capture_turn {
                    CAPTURE_TOOL_ROUNDS
                } else if application_turn {
                    APPLICATION_CREATE_TOOL_ROUNDS
                } else {
                    MAX_TOOL_ROUNDS
                };
                let mut final_content = String::new();
                // Whether the model ended the loop by answering (no tool call) rather than by
                // exhausting the budget, and whether it actually wrote a board this turn. Those
                // two together mark a capture complete — not a `platforms/reload`.
                let mut answered = false;
                let mut wrote_board_this_turn = false;
                // The chip-capture counterpart: a chip capture completes on a written chip, so the
                // two ending conditions stay separate.
                let mut wrote_chip_this_turn = false;
                // Wider than the capture-ending flag: any `platform/write` that landed a board **or**
                // a chip moved the catalogue, so the app re-reads it. Kept separate so a chip write
                // cannot end a board capture.
                let mut wrote_platform_this_turn = false;
                // The application flow's artifact: a composition the door **wrote into a tree**.
                // `ComposeApplication` answers `file` only when the caller named a `rootDir`, so this
                // is what tells the app the running project now states a design it should read back.
                let mut wrote_composition_this_turn = false;
                // A component create completes on `idf_add_component` returning its skeleton — the
                // spec and the five files land in the same call, so a non-empty `files` is the
                // whole artifact. Its **fill** is the second stage, and the flow's state is what
                // tracks both: it moves on the results below rather than on the answer, so a model
                // that claims a fill it did not land cannot close the flow.
                let mut wrote_component_this_turn = false;
                // A **kept** fill rewrites the component's code and its spec, so the app's component
                // view is stale for the same reason a create makes it stale. Read from the tool
                // result by `component_flow_after`, never from the answer.
                let mut filled_component_this_turn = false;
                // A **repair** rewrites a record, which is what a row's `problems` are read from, so
                // the row is stale for the same reason a fill makes it stale. A clean audit writes
                // nothing, so it does not set this.
                let mut repaired_component_this_turn = false;
                // The flow as this turn leaves it, starting from the snapshot taken above. Kept in a
                // local so the turn's guidance stays fixed while its state does not: the add and the
                // fill can happen in different rounds of the same request.
                let mut in_turn_flow = component_flow.clone();
                // The application flow as this turn leaves it: `Describing` until a brief comes
                // back, `Briefed` until a composition does.
                let mut in_turn_application_flow = application_flow;
                // Set when a round **kept** a fill and left the flow in `Auditing`: the fill owes the
                // record's own answer, and this turn's guidance was chosen before the fill existed.
                // The step is therefore stated in the transcript (below) and, if the model answers
                // without taking it, asked for once more — the audit is the end of the flow, not an
                // optional extra the turn may skip.
                let mut audit_due = false;

                for round in 0..max_tool_rounds {
                    let (tx, rx) = tokio::sync::oneshot::channel();
                    if self
                        .llm_tx
                        .send(LlmMessage::CompleteWithTools {
                            messages: messages.clone(),
                            tools: tools.clone(),
                            reply_to: tx,
                        })
                        .await
                        .is_err()
                    {
                        return serde_json::json!({"error": "LLM actor not available"});
                    }

                    let llm_response = match rx.await {
                        Ok(Ok(content)) => content,
                        Ok(Err(e)) => return serde_json::json!({"error": e.to_string()}),
                        Err(_) => return serde_json::json!({"error": "LLM actor response error"}),
                    };

                    tracing::info!(
                        "[COORDINATOR] ← LLM response round {} (len={} chars)",
                        round + 1,
                        llm_response.len()
                    );

                    // Native `tool_calls`, DSML/XML synthesised into JSON, or a
                    // plain-text answer — one classifier for all three structures.
                    let (tool_calls, text) = Self::tool_calls_or_text(&llm_response);
                    if tool_calls.is_empty() {
                        // A kept fill this turn owes the record's own answer. An answer that arrives
                        // without it is not the end of the turn: the audit is the step the fill
                        // leaves, the transcript already names it, and the flow would otherwise wait
                        // for a sentence the person has no reason to send. Once only — a second
                        // answer is accepted, so a model that will not call the audit cannot hold
                        // the turn open.
                        if audit_due {
                            audit_due = false;
                            final_content = text;
                            continue;
                        }
                        final_content = text;
                        answered = true;
                        break;
                    }

                    tracing::info!(
                        "[COORDINATOR] tool round {}: executing {} tool call(s)",
                        round + 1,
                        tool_calls.len()
                    );
                    // The person watching the sheet should see the authoring flow move: one activity
                    // line per round, named for the tools the round is about to call. It goes out
                    // before the call, so the wait itself reads as work rather than as a stall — and
                    // only during an authoring flow, because an ordinary chat's tool rounds are not
                    // a progress bar. The line rides the same build-event log the right pane
                    // already streams.
                    if component_turn {
                        let names: Vec<&str> = tool_calls
                            .iter()
                            .filter_map(|tc| tc["function"]["name"].as_str())
                            .collect();
                        self.activity(
                            "component/create",
                            "create",
                            "info",
                            format!("Step {}: {}", round + 1, names.join(", ")),
                            None,
                        );
                    } else if capture_turn {
                        let names: Vec<&str> = tool_calls
                            .iter()
                            .filter_map(|tc| tc["function"]["name"].as_str())
                            .collect();
                        let flow = if chip_capture {
                            CaptureFlow::Chip
                        } else {
                            CaptureFlow::Board
                        };
                        // Which stage this round is **about to** work on, marked active before the
                        // call goes out: the same reason the line goes out before the call, and the
                        // same single stream. The stage comes from the tool name and its `kind`
                        // argument because the results that would say it do not exist yet.
                        let active =
                            capture_active(flow, self.capture_snapshot.as_ref(), &tool_calls);
                        self.activity_with_capture(
                            if chip_capture {
                                "chip/capture"
                            } else {
                                "board/capture"
                            },
                            "capture",
                            "info",
                            format!("Step {}: {}", round + 1, names.join(", ")),
                            None,
                            Some(&active),
                        );
                        self.capture_snapshot = Some(active);
                    } else if application_turn {
                        let names: Vec<&str> = tool_calls
                            .iter()
                            .filter_map(|tc| tc["function"]["name"].as_str())
                            .collect();
                        self.activity(
                            "application/create",
                            "compose",
                            "info",
                            format!("Step {}: {}", round + 1, names.join(", ")),
                            None,
                        );
                    }
                    let tool_results = self.execute_tool_calls(&tool_calls).await;
                    // The component flow moves on what the tools **reported**, once per round, so an
                    // add in round one and a kept fill in round two both land inside this turn.
                    //
                    // A kept fill leaves the flow in `Auditing` — the gate has spoken, the record has
                    // not. The turn's guidance was chosen when it began (the fill), so the step the
                    // fill leaves is stated here, beside the result that created it, and `audit_due`
                    // remembers that the turn is not finished until it is taken. Skipped when the
                    // round already ran the audit, so a model that did both in one round is not told
                    // to do it twice.
                    let mut audit_owed: Option<String> = None;
                    if component_turn {
                        let (after, kept_fill) =
                            component_flow_after(in_turn_flow.take(), &tool_results);
                        in_turn_flow = after;
                        filled_component_this_turn |= kept_fill;
                        // Whether this round already asked for the record — about **this**
                        // component. An audit of the whole library, or of something else, is not
                        // this flow's step and does not stop the step from being stated.
                        let probed = tool_results.iter().any(|r| {
                            matches!(
                                r.get("tool_name").and_then(|v| v.as_str()),
                                Some("idf_component_audit") | Some("idf_component_repair")
                            ) && provenance_entry(in_turn_flow.as_ref(), r).is_some()
                        });
                        if kept_fill && !probed {
                            if let Some(ComponentFlow::Auditing { name, .. }) = &in_turn_flow {
                                audit_due = true;
                                audit_owed = Some(name.clone());
                            }
                        }
                    }
                    // The application flow moves on its own doors' answers, from the results: a
                    // brief closes `Describing`, a composition closes the flow. Never from prose.
                    if application_turn {
                        in_turn_application_flow =
                            application_flow_after(in_turn_application_flow, &tool_results);
                    }
                    // A repair rewrote a record, so the rows drawn from it are stale.
                    repaired_component_this_turn |= tool_results.iter().any(|r| {
                        r.get("tool_name").and_then(|v| v.as_str()) == Some("idf_component_repair")
                            && r.pointer("/result/repaired")
                                .and_then(|v| v.as_u64())
                                .unwrap_or(0)
                                > 0
                    });
                    // A successful `platform/write` of `kind: board` is the concrete sign the
                    // catalogue entry landed; the write result carries the validation diagnostic,
                    // whose `kind` names what was written (`board` vs `chip`).
                    wrote_board_this_turn |= tool_results.iter().any(|r| {
                        r.get("tool_name").and_then(|v| v.as_str()) == Some("platform/write")
                            && r.pointer("/result/written").and_then(|v| v.as_bool()) == Some(true)
                            && r.pointer("/result/validation/kind")
                                .and_then(|v| v.as_str())
                                == Some("board")
                    });
                    // A written chip is what ends a chip capture; the read-back is the same structure,
                    // only the validation's `kind` differs.
                    wrote_chip_this_turn |= tool_results.iter().any(|r| {
                        r.get("tool_name").and_then(|v| v.as_str()) == Some("platform/write")
                            && r.pointer("/result/written").and_then(|v| v.as_bool()) == Some(true)
                            && r.pointer("/result/validation/kind")
                                .and_then(|v| v.as_str())
                                == Some("chip")
                    });
                    // The component counterpart: `idf_add_component` returns the skeleton's
                    // `files` on success and an `error` on refusal, so a non-empty list is the
                    // artifact. (`idf_component_edit` is not required for completion — a create is
                    // finished when the component exists, even if its code is still to be filled.)
                    wrote_component_this_turn |= tool_results.iter().any(|r| {
                        r.get("tool_name").and_then(|v| v.as_str()) == Some("idf_add_component")
                            && r.pointer("/result/files")
                                .and_then(|v| v.as_array())
                                .map(|files| !files.is_empty())
                                .unwrap_or(false)
                    });
                    // Any landed platform write — board or chip — moves the catalogue.
                    wrote_platform_this_turn |= tool_results.iter().any(|r| {
                        r.get("tool_name").and_then(|v| v.as_str()) == Some("platform/write")
                            && r.pointer("/result/written").and_then(|v| v.as_bool()) == Some(true)
                            && matches!(
                                r.pointer("/result/validation/kind")
                                    .and_then(|v| v.as_str()),
                                Some("board") | Some("chip")
                            )
                    });
                    // A composition the door wrote is the application flow's artifact — see
                    // `composition_written` for why it is read from `file.written`.
                    wrote_composition_this_turn |= composition_written(&tool_results);
                    // The capture's stages move on what the tools **reported** — the same results
                    // `wrote_board_this_turn` and `wrote_chip_this_turn` read, so the stepper cannot
                    // claim more than the loop's own completion check. A round that moved a stage
                    // gets one more line, worded from the snapshot (the captured entry, the stage
                    // that refused with its refusal, or the stage that just finished) — and a round
                    // that moved nothing stays silent, so a research round is not two lines.
                    if capture_turn {
                        let flow = if chip_capture {
                            CaptureFlow::Chip
                        } else {
                            CaptureFlow::Board
                        };
                        let after =
                            capture_snapshot(flow, self.capture_snapshot.as_ref(), &tool_results);
                        let moved = self
                            .capture_snapshot
                            .as_ref()
                            .map(|before| before.stages != after.stages)
                            .unwrap_or(true);
                        if moved {
                            let summary = after.summary_after(self.capture_snapshot.as_ref());
                            self.activity_with_capture(
                                if chip_capture {
                                    "chip/capture"
                                } else {
                                    "board/capture"
                                },
                                "capture",
                                after.level(),
                                summary,
                                None,
                                Some(&after),
                            );
                        }
                        self.capture_snapshot = Some(after);
                    }
                    let tool_results_text = serde_json::to_string_pretty(&tool_results)
                        .unwrap_or_else(|_| "[]".to_string());
                    messages.push(spire_core::subsystems::chat::chat::ChatMessageData {
                        id: format!("tool-results-{}", round + 1),
                        role: "user".to_string(),
                        content: format!("Tool execution results:\n{}", tool_results_text),
                        timestamp: chrono::Utc::now().to_rfc3339(),
                        widget: None,
                    });
                    // The fill that just landed owes the record's own answer, and this turn was handed
                    // the *fill* guidance when it began. The step is a sequence, not a rule: the
                    // audit's findings are the audit's, and this message only says which call comes
                    // next.
                    if let Some(name) = audit_owed {
                        messages.push(spire_core::subsystems::chat::chat::ChatMessageData {
                            id: format!("component-audit-{}", round + 1),
                            role: "user".to_string(),
                            content: format!(
                                "The fill of `{name}` was kept: its code passed the component's own \
                                 host test. One step is left — call `idf_component_audit` with `name` \
                                 `{name}` (omit `root`) and report what it answers."
                            ),
                            timestamp: chrono::Utc::now().to_rfc3339(),
                            widget: None,
                        });
                    }
                    // If the cap is reached on a tool-calling round, the model never
                    // answered. Its text is empty, and returning that is the empty turn
                    // users read as "Add board does nothing" — answer with the next step
                    // instead.
                    final_content = text;
                }

                // The flow ends only when this turn completed it — the model wrote the artifact its
                // flow is about and then answered. A chip capture completes on a chip write; a
                // board capture on a board write (a chip written first does not end it); a
                // component create on `idf_add_component` returning its files. Leaving early is
                // what dropped a live capture back to ordinary chat.
                let capture_completed = if chip_capture {
                    wrote_chip_this_turn
                } else {
                    wrote_board_this_turn
                };
                if capture_turn && answered && capture_completed {
                    self.capture_in_progress = false;
                    self.chip_capture_in_progress = false;
                    // The flow is closed, so the last round's snapshot is the record of it: the UI
                    // keeps the one it was sent, and a new capture opens clean because the intent
                    // match sets `pending` again.
                    self.capture_snapshot = None;
                }
                // A capture that **stopped to ask** — "which board?", "is this the right chip?" —
                // has neither failed nor finished: the model answered instead of calling a tool,
                // and the next turn continues from the stages this one settled. Said out loud so
                // the stepper reads as at rest rather than as a spinner nobody is driving; the
                // stages are left exactly as they are, because nothing in the results says which
                // stage a question is *about*. Emitted once per question (`!waiting`), not on every
                // turn that repeats one.
                if capture_turn
                    && answered
                    && !capture_completed
                    && self
                        .capture_snapshot
                        .as_ref()
                        .is_some_and(|snapshot| !snapshot.waiting)
                {
                    if let Some(settled) = self.capture_snapshot.take() {
                        let at_rest = settled.waiting();
                        self.activity_with_capture(
                            if chip_capture {
                                "chip/capture"
                            } else {
                                "board/capture"
                            },
                            "capture",
                            "info",
                            crate::actors::capture_flow::WAITING_LINE,
                            None,
                            Some(&at_rest),
                        );
                        self.capture_snapshot = Some(at_rest);
                    }
                }
                // The component flow is **not** closed on the add: it moves to `Filling`, which is
                // what keeps the fill's guidance and its narrowed surface in front of the model for
                // the turn that answers "want the code as well?". It closes when a fill is kept and
                // the record it left is **audited clean** (or repaired) — and `component_flow_after`
                // is the only thing that decides any of that, from the results.
                if component_turn {
                    self.component_flow = in_turn_flow.clone();
                }
                // The application flow's end is a **composition**: the door returned a `spec`, and
                // the artifact this flow exists to produce exists. A brief alone leaves it open.
                if application_turn {
                    self.application_flow = in_turn_application_flow;
                }
                if !answered {
                    tracing::warn!(
                        "[COORDINATOR] tool loop exhausted {} rounds (capture_turn={}, chip_capture={}, component_turn={}, wrote_board={}, wrote_chip={}, wrote_component={}, filled_component={}, audit_due={}); answering with the next step",
                        max_tool_rounds,
                        capture_turn,
                        chip_capture,
                        component_turn,
                        wrote_board_this_turn,
                        wrote_chip_this_turn,
                        wrote_component_this_turn,
                        filled_component_this_turn,
                        audit_due
                    );
                }

                if final_content.trim().is_empty() {
                    final_content = Self::unfinished_turn_message(
                        capture_turn,
                        chip_capture,
                        &in_turn_flow,
                        in_turn_application_flow,
                    );
                }

                serde_json::json!({
                    "content": final_content,
                    // Whether this turn moved the catalogue. The app bumps its boards/chips tick
                    // when true, so a capture's new entry appears without a manual reload — and its
                    // appearing is the visible proof the capture succeeded.
                    "platforms_changed": wrote_platform_this_turn,
                    // Whether this turn created a component, filled one and kept the fill, or
                    // corrected a record. Kept separate from `platforms_changed`: a component is a
                    // library artifact, so the app re-reads component status rather than the
                    // platform catalogue. A **clean** audit writes nothing and is deliberately not
                    // here — the rows it read are still the rows they were.
                    "components_changed": wrote_component_this_turn
                        || filled_component_this_turn
                        || repaired_component_this_turn,
                    // Whether this turn **wrote a composition into the open project**. The app
                    // re-reads the tree's design on it, so the card flips from "undesigned" to the
                    // review — and then to "Scaffold in detail" — the moment the file lands rather
                    // than on the next visit. A kept file is not here: the tree states something else.
                    "composition_changed": wrote_composition_this_turn,
                })
            }
            "llm/stream" => {
                let prompt = params.get("prompt").and_then(|v| v.as_str()).unwrap_or("");
                let (tx, rx) = tokio::sync::oneshot::channel();
                if self
                    .llm_tx
                    .send(LlmMessage::Stream {
                        prompt: prompt.to_string(),
                        reply_to: tx,
                    })
                    .await
                    .is_err()
                {
                    return serde_json::json!({"error": "LLM actor not available"});
                }
                match rx.await {
                    Ok(Ok(mut chunk_rx)) => {
                        let mut full = String::new();
                        while let Some(chunk) = chunk_rx.recv().await {
                            full.push_str(&chunk);
                        }
                        serde_json::json!({"content": full})
                    }
                    Ok(Err(e)) => serde_json::json!({"error": e.to_string()}),
                    Err(_) => serde_json::json!({"error": "LLM actor response error"}),
                }
            }
            "llm/updateConfig" => {
                let api_key = params
                    .get("apiKey")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let model = params
                    .get("model")
                    .and_then(|v| v.as_str())
                    .unwrap_or(&spire_core::subsystems::llm::llm::LlmConfig::default().model)
                    .to_string();
                let api_url = params
                    .get("apiUrl")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let max_tokens = params
                    .get("maxTokens")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(4096) as u32;
                let temperature = params
                    .get("temperature")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.7) as f32;
                let strict_mode = params
                    .get("strictMode")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                // Off unless the settings UI turns it on: a provider that rejects the field keeps
                // receiving the body it always did (see `LlmConfig::disable_thinking`).
                let disable_thinking = params
                    .get("disableThinking")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(
                        spire_core::subsystems::llm::llm::LlmConfig::default().disable_thinking,
                    );
                // Also off unless asked for: the penalties are the DeepSeek-era guard, and a local
                // Qwen3 collapses with them (see `LlmConfig::disable_repetition_penalties`).
                let disable_repetition_penalties = params
                    .get("disableRepetitionPenalties")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(
                        spire_core::subsystems::llm::llm::LlmConfig::default()
                            .disable_repetition_penalties,
                    );
                // The wire this connection speaks. Absent keeps the meaning this RPC has
                // always had — an OpenAI-compatible HTTP endpoint — and an explicit
                // `"apple_foundation_models"` makes `apiUrl` the on-device helper's path
                // and `apiKey` irrelevant (see `LlmConfig::provider`).
                let provider = params
                    .get("provider")
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .unwrap_or_default();
                let (tx, rx) = tokio::sync::oneshot::channel();
                // One entry, every role: this RPC predates the role assignment and
                // carries no profile name, so it means "use this connection for
                // everything" and leaves the store alone (a runtime-only change,
                // as it always was). Profiles are edited through config/saveProfile
                // and pointed at through config/setAssignment.
                let entry = spire_core::subsystems::llm::llm::LlmConfig {
                    provider,
                    api_key,
                    model,
                    api_url,
                    max_tokens,
                    temperature,
                    strict_mode,
                    disable_thinking,
                    disable_repetition_penalties,
                };
                if self
                    .llm_tx
                    .send(LlmMessage::UpdateConfig {
                        configs: spire_core::subsystems::llm::llm::LlmRoleConfigs::all_from(entry),
                        reply_to: tx,
                    })
                    .await
                    .is_err()
                {
                    return serde_json::json!({"error": "LLM actor not available"});
                }
                match rx.await {
                    Ok(Ok(())) => serde_json::json!({"success": true}),
                    Ok(Err(e)) => serde_json::json!({"error": e.to_string()}),
                    Err(_) => serde_json::json!({"error": "LLM actor response error"}),
                }
            }

            // ── Platform methods ──
            "platforms/list" => {
                // The graph is the catalogue. It is seeded from the **union** of the stores, so it
                // already holds the boards as well as the chips — nothing is appended here — and
                // the read is one derivation (`platform_catalogue::load_catalogue` deduplicates by
                // id and decodes each node once).
                match crate::platform_catalogue::load_catalogue(&self.memory_graph_tx).await {
                    Ok(platforms) if !platforms.is_empty() => {
                        // A listing is a graph answer, so it is also the process's latest one: the
                        // synchronous lookup a wizard or a build reaches for next
                        // (`Platform::from_registry`) then answers as this screen did.
                        crate::platform::Platform::publish_catalogue(platforms.clone());
                        platforms_listing(platforms)
                    }
                    // The startup phase chain may not have seeded the graph yet (or a fresh DB
                    // cleared it). The YAML stores are still the import fixtures, so fall back to
                    // reading them directly rather than showing an empty list.
                    Ok(_) => platforms_listing(
                        crate::platform::Platform::load_registry().unwrap_or_default(),
                    ),
                    Err(e) => serde_json::json!({"error": e}),
                }
            }

            // ── Capability profile ──
            // The resolved read: a board's capabilities, with the values the seeder stored on the
            // edges. Prefer the shared knowledge store — the FFI seeds there, because its project
            // graph is not up until a project is opened — and fall back to the project graph, which
            // is where the CLI's `PlatformBootstrapPhase` seeds the same data.
            "capabilities/profile" => {
                let board_id = params
                    .get("board")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default();
                if board_id.is_empty() {
                    return serde_json::json!({"error": "Missing 'board' parameter"});
                }
                let graph = self
                    .ffi
                    .as_ref()
                    .map(|d| d.knowledge_graph_tx.clone())
                    .unwrap_or_else(|| self.memory_graph_tx.clone());
                match crate::capabilities::resolved_profile(&graph, board_id).await {
                    Ok(profile) => profile,
                    Err(e) => serde_json::json!({"error": e.to_string()}),
                }
            }

            // ── Re-seed the platform catalogue ──
            // After a capture writes YAML the graph still holds the previous catalogue until
            // `BootstrapPlatforms` runs again. Re-seed the **same** graph the startup phase seeded —
            // the app's shared knowledge store, the CLI's project graph — which is what makes an
            // in-app capture visible without a restart.
            "platforms/reload" => {
                let graph = self
                    .ffi
                    .as_ref()
                    .map(|d| d.knowledge_graph_tx.clone())
                    .unwrap_or_else(|| self.memory_graph_tx.clone());
                match crate::actors::platform_codec::seed_platforms(
                    &graph,
                    crate::actors::platform_codec::SeedMode::Replace,
                )
                .await
                {
                    Ok(count) => serde_json::json!({ "ok": true, "count": count }),
                    Err(e) => serde_json::json!({ "ok": false, "error": e }),
                }
            }

            // ── Attach a picture to a board ──
            // The configuration screen's **Add Picture…**: copy the chosen image beside the board
            // YAML, record its bare filename as `image:`, and re-seed so the resolved absolute path
            // reaches `platforms/config` — which is what lets the screen draw the picture the moment
            // the choice is made, without a restart. No model in the loop: the file is the request.
            "platform/set_image" => {
                let graph = self
                    .ffi
                    .as_ref()
                    .map(|d| d.knowledge_graph_tx.clone())
                    .unwrap_or_else(|| self.memory_graph_tx.clone());
                match crate::actors::platform_tools::set_board_image(&graph, &params).await {
                    Ok(value) => value,
                    Err(e) => serde_json::json!({ "ok": false, "error": e }),
                }
            }

            // ── Capability vocabulary ──
            // The **catalogue**, not a board's facts: every capability path a device `roles:` may name,
            // grouped by category. Read straight from the embedded vocabulary, which is also what
            // validates a board's `devices:` and an application's `resources[].role`, so the picker
            // and the validator are one source and cannot offer a name the writer would refuse.
            "capabilities/vocabulary" => {
                // One reply for the picker and for a refusal's echo
                // ([`crate::actors::platform_tools::vocabulary_reply`]).
                crate::actors::platform_tools::vocabulary_reply()
            }

            // ── Platform configuration (the full view) ──
            // Everything the configuration screen shows, read from the **graph** — the canonical
            // store — not the registry YAML, which is only the seed. The platform nodes carry the
            // typed facts; every declared value rides an edge: `realizes`/`provides`/`carries` for
            // capabilities and companions, `pins` for wiring.
            "platforms/config" => {
                use spire_core::models::memory_graph::RelationshipType;

                let graph = self
                    .ffi
                    .as_ref()
                    .map(|d| d.knowledge_graph_tx.clone())
                    .unwrap_or_else(|| self.memory_graph_tx.clone());

                let (tx, rx) = tokio::sync::oneshot::channel();
                if graph
                    .send(MemoryGraphMessage::GetPlatforms { reply_to: tx })
                    .await
                    .is_err()
                {
                    return serde_json::json!({"error": "Memory graph actor not available"});
                }
                let nodes = match rx.await {
                    Ok(Ok(nodes)) => nodes,
                    Ok(Err(e)) => return serde_json::json!({"error": e.to_string()}),
                    Err(e) => {
                        return serde_json::json!({"error": format!("Memory graph response error: {e}")})
                    }
                };

                let mut out = Vec::new();
                // The configuration screen is a reader of the record too: publish the catalogue it
                // read, so the wizard and the build paths that follow answer as this screen does.
                crate::platform::Platform::publish_catalogue(
                    crate::platform_catalogue::catalogue_from_nodes(&nodes),
                );
                for node in &nodes {
                    let Some(platform) =
                        crate::actors::platform_codec::platform_json_to_spire(node)
                    else {
                        continue;
                    };
                    let (tx, rx) = tokio::sync::oneshot::channel();
                    let _ = graph
                        .send(MemoryGraphMessage::GetRelationships {
                            node_id: platform.id.clone(),
                            reply_to: tx,
                        })
                        .await;
                    let edges = rx
                        .await
                        .unwrap_or_else(|_| Ok(Vec::new()))
                        .unwrap_or_default();

                    let mut realizes = Vec::new();
                    let mut provides = Vec::new();
                    let mut carries = Vec::new();
                    let mut pins = Vec::new();
                    let mut devices = Vec::new();
                    for e in &edges {
                        let properties =
                            serde_json::to_value(&e.properties).unwrap_or(serde_json::Value::Null);
                        match &e.edge_type {
                            RelationshipType::Realizes if e.from_id == platform.id => {
                                realizes.push(serde_json::json!({
                                    "capability": e.to_id,
                                    "properties": properties,
                                }));
                            }
                            RelationshipType::Provides if e.from_id == platform.id => {
                                provides.push(serde_json::json!({
                                    "capability": e.to_id,
                                    "properties": properties,
                                }));
                            }
                            RelationshipType::Carries if e.from_id == platform.id => {
                                carries.push(serde_json::json!({
                                    "chip": e.to_id,
                                    "properties": properties,
                                }));
                            }
                            RelationshipType::Pins if e.from_id == platform.id => {
                                let function = e
                                    .to_id
                                    .strip_prefix(&format!("{}/pins/", platform.id))
                                    .unwrap_or(&e.to_id)
                                    .to_string();
                                pins.push(serde_json::json!({
                                    "function": function,
                                    "properties": properties,
                                }));
                            }
                            // A part the board carries: the `Device` node's name is what an
                            // application's `resources:` refers to; the board's values ride the
                            // `devices` edge, and the part's `role` is a second edge out of the
                            // device node, looked up here so it is *read*, never re-derived.
                            RelationshipType::Devices if e.from_id == platform.id => {
                                let name = e
                                    .to_id
                                    .strip_prefix(&format!("{}/devices/", platform.id))
                                    .unwrap_or(&e.to_id)
                                    .to_string();
                                let (tx, rx) = tokio::sync::oneshot::channel();
                                let _ = graph
                                    .send(MemoryGraphMessage::GetRelationships {
                                        node_id: e.to_id.clone(),
                                        reply_to: tx,
                                    })
                                    .await;
                                let device_edges = rx
                                    .await
                                    .unwrap_or_else(|_| Ok(Vec::new()))
                                    .unwrap_or_default();
                                let role = device_edges
                                    .iter()
                                    .find(|d| {
                                        d.edge_type == RelationshipType::Role
                                            && d.from_id == e.to_id
                                    })
                                    .map(|d| d.to_id.clone());
                                devices.push(serde_json::json!({
                                    "name": name,
                                    "role": role,
                                    "properties": properties,
                                }));
                            }
                            _ => {}
                        }
                    }

                    let listing = PlatformConfig {
                        platform: &platform,
                        embedded: platform.is_embedded(),
                        kind: platform.kind(),
                        capability_blocks: serde_json::json!({
                            "realizes": realizes,
                            "provides": provides,
                            "carries": carries,
                            "pins": pins,
                            "devices": devices,
                        }),
                    };
                    out.push(serde_json::to_value(listing).unwrap_or(serde_json::Value::Null));
                }

                serde_json::json!({ "platforms": out })
            }

            // ── System methods ──
            "system/status" => {
                let (tx, rx) = tokio::sync::oneshot::channel();
                if self
                    .system_tx
                    .send(SystemMessage::GetStatus { reply_to: tx })
                    .await
                    .is_err()
                {
                    return serde_json::json!({"error": "System actor not available"});
                }
                match rx.await {
                    Ok(status) => status,
                    Err(_) => serde_json::json!({"error": "System actor response error"}),
                }
            }
            "system/shutdown" => {
                let (tx, rx) = tokio::sync::oneshot::channel();
                if self
                    .system_tx
                    .send(SystemMessage::Shutdown { reply_to: tx })
                    .await
                    .is_err()
                {
                    return serde_json::json!({"error": "System actor not available"});
                }
                match rx.await {
                    Ok(Ok(())) => serde_json::json!({"success": true}),
                    Ok(Err(e)) => serde_json::json!({"error": e.to_string()}),
                    Err(_) => serde_json::json!({"error": "System actor response error"}),
                }
            }
            "system/config/get" => {
                let key = params.get("key").and_then(|v| v.as_str()).unwrap_or("");
                let (tx, rx) = tokio::sync::oneshot::channel();
                if self
                    .system_tx
                    .send(SystemMessage::GetConfig {
                        key: key.to_string(),
                        reply_to: tx,
                    })
                    .await
                    .is_err()
                {
                    return serde_json::json!({"error": "System actor not available"});
                }
                match rx.await {
                    Ok(Some(value)) => serde_json::json!({"value": value}),
                    Ok(None) => serde_json::json!({"value": null}),
                    Err(_) => serde_json::json!({"error": "System actor response error"}),
                }
            }

            // ── Config Storage (via MemoryGraph) ──
            "config/get" => {
                let key = params.get("key").and_then(|v| v.as_str()).unwrap_or("");
                let (tx, rx) = tokio::sync::oneshot::channel();
                if self
                    .memory_graph_tx
                    .send(MemoryGraphMessage::GetConfig {
                        key: key.to_string(),
                        reply_to: tx,
                    })
                    .await
                    .is_err()
                {
                    return serde_json::json!({"error": "MemoryGraph actor not available"});
                }
                match rx.await {
                    Ok(Ok(Some(value))) => serde_json::json!({"value": value}),
                    Ok(Ok(None)) => serde_json::json!({"value": null}),
                    Ok(Err(e)) => serde_json::json!({"error": e.to_string()}),
                    Err(_) => serde_json::json!({"error": "MemoryGraph actor response error"}),
                }
            }
            "config/getAll" => spire_core::config::global_config_json(),
            "config/set" => {
                let key = params.get("key").and_then(|v| v.as_str()).unwrap_or("");
                let value_str = params
                    .get("value")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                if !key.starts_with("deepseek.") && !key.starts_with("tavily.") {
                    return serde_json::json!({"error": "Only deepseek.* and tavily.* keys supported"});
                }
                if let Err(e) = spire_core::config::set_global_llm_config_key(key, &value_str) {
                    return serde_json::json!({"error": e});
                }
                // A `deepseek.*` key edits the base entry and a `*_profile` key
                // re-points a role, so the resolved triple is re-read either way:
                // pushing it is what makes the change live on the next call.
                let (tx_llm, rx_llm) = tokio::sync::oneshot::channel();
                if self
                    .llm_tx
                    .send(crate::actors::LlmMessage::UpdateConfig {
                        configs: spire_core::config::resolve_llm_configs(),
                        reply_to: tx_llm,
                    })
                    .await
                    .is_ok()
                {
                    let _ = rx_llm.await;
                }
                serde_json::json!({"success": true})
            }

            // ── Named LLM profiles ──
            //
            // Several entries kept side by side — each one a model + endpoint +
            // key + settings — and an `assignment` naming the entry each role
            // uses. Editing an entry or re-pointing a role pushes the resolved
            // triple into the running `LlmActor`, so a change takes effect on the
            // next call: no restart, and no second copy for the caller to keep in
            // step.
            "config/listProfiles" => spire_core::config::llm_profiles_json(),
            "config/getProfile" => {
                let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
                match spire_core::config::load_llm_profile(name) {
                    Some(config) => serde_json::json!({
                        "name": name,
                        "config": config,
                        "roles": spire_core::config::roles_using_llm_profile(name),
                    }),
                    None => serde_json::json!({"error": format!("unknown profile: {name}")}),
                }
            }
            "config/saveProfile" => {
                let name = params
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                // Over the profile's own settings, not the defaults: a caller
                // that sends only what it changed edits rather than resets.
                let base = spire_core::config::load_llm_profile(&name).unwrap_or_default();
                let config = match params
                    .get("config")
                    .and_then(|v| llm_config_from_rpc(v, &base))
                {
                    Some(config) => config,
                    None => {
                        return serde_json::json!(
                            {"error": "config/saveProfile expects a config object"}
                        )
                    }
                };
                if let Err(e) = spire_core::config::save_llm_profile(&name, &config) {
                    return serde_json::json!({"error": e});
                }
                // Hot-swap only when a role uses the saved entry: editing an entry
                // nothing points at must not take the process away from the ones
                // that are live.
                let roles = spire_core::config::roles_using_llm_profile(&name);
                if !roles.is_empty() {
                    let (tx, rx) = tokio::sync::oneshot::channel();
                    if self
                        .llm_tx
                        .send(crate::actors::LlmMessage::UpdateConfig {
                            configs: spire_core::config::resolve_llm_configs(),
                            reply_to: tx,
                        })
                        .await
                        .is_ok()
                    {
                        let _ = rx.await;
                    }
                }
                serde_json::json!({
                    "success": true,
                    "config": config,
                    "roles": roles,
                    "assignment": spire_core::config::llm_profiles().assignment,
                })
            }
            "config/deleteProfile" => {
                let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
                match spire_core::config::delete_llm_profile(name) {
                    Ok(()) => serde_json::json!({"success": true}),
                    Err(e) => serde_json::json!({"error": e}),
                }
            }
            // Point ONE role at a profile: `{"role":"planning","name":"local"}`.
            "config/setAssignment" => {
                let role = params.get("role").and_then(|v| v.as_str()).unwrap_or("");
                let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
                let assignment = match spire_core::config::assign_llm_role(role, name) {
                    Ok(assignment) => assignment,
                    Err(e) => return serde_json::json!({"error": e}),
                };
                let (tx, rx) = tokio::sync::oneshot::channel();
                if self
                    .llm_tx
                    .send(crate::actors::LlmMessage::UpdateConfig {
                        configs: spire_core::config::resolve_llm_configs(),
                        reply_to: tx,
                    })
                    .await
                    .is_ok()
                {
                    let _ = rx.await;
                }
                serde_json::json!({"success": true, "assignment": assignment})
            }
            // Point EVERY role at one profile — "use this configuration
            // everywhere". The pre-entry store had exactly one active profile for
            // all roles and this is that gesture; the settings UI uses
            // config/setAssignment, so this exists for an older client.
            "config/setActiveProfile" => {
                let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
                let assignment = match spire_core::config::assign_all_llm_roles(name) {
                    Ok(assignment) => assignment,
                    Err(e) => return serde_json::json!({"error": e}),
                };
                let (tx, rx) = tokio::sync::oneshot::channel();
                if self
                    .llm_tx
                    .send(crate::actors::LlmMessage::UpdateConfig {
                        configs: spire_core::config::resolve_llm_configs(),
                        reply_to: tx,
                    })
                    .await
                    .is_ok()
                {
                    let _ = rx.await;
                }
                serde_json::json!({
                    "success": true,
                    "active": name,
                    "assignment": assignment,
                    "config": spire_core::config::load_llm_profile(name),
                })
            }

            // ── Config Sync (flush WAL) ──
            "config/sync" => {
                let (tx, rx) = tokio::sync::oneshot::channel();
                if self
                    .memory_graph_tx
                    .send(MemoryGraphMessage::Sync { reply_to: tx })
                    .await
                    .is_err()
                {
                    return serde_json::json!({"error": "MemoryGraph actor not available"});
                }
                match rx.await {
                    Ok(Ok(())) => serde_json::json!({"success": true}),
                    Ok(Err(e)) => serde_json::json!({"error": e.to_string()}),
                    Err(_) => serde_json::json!({"error": "MemoryGraph actor response error"}),
                }
            }

            // ── MCP Config (stored in MemoryGraph) ──
            "mcp/config/get" => {
                let (tx, rx) = tokio::sync::oneshot::channel();
                if self
                    .memory_graph_tx
                    .send(MemoryGraphMessage::GetMcpConfig { reply_to: tx })
                    .await
                    .is_err()
                {
                    return serde_json::json!({"error": "MemoryGraph actor not available"});
                }
                match rx.await {
                    Ok(Ok(servers)) => serde_json::json!({"servers": servers}),
                    Ok(Err(e)) => serde_json::json!({"error": e.to_string()}),
                    Err(_) => serde_json::json!({"error": "MemoryGraph actor response error"}),
                }
            }
            "mcp/config/import" => {
                let servers: Vec<McpServerConfigEntry> = if let Some(config_val) =
                    params.get("config")
                {
                    match serde_json::from_value::<McpConfigFile>(config_val.clone()) {
                        Ok(cfg) => cfg.servers,
                        Err(e) => {
                            return serde_json::json!({"error": format!("Invalid config format: {}", e)});
                        }
                    }
                } else if let Some(config_path) = params.get("path").and_then(|v| v.as_str()) {
                    if config_path.is_empty() {
                        return serde_json::json!({"error": "Missing 'path' parameter"});
                    }
                    let content = match std::fs::read_to_string(config_path) {
                        Ok(c) => c,
                        Err(e) => {
                            return serde_json::json!({"error": format!("Failed to read config file: {}", e)})
                        }
                    };
                    match serde_json::from_str::<McpConfigFile>(&content) {
                        Ok(cfg) => cfg.servers,
                        Err(e) => {
                            return serde_json::json!({"error": format!("Failed to parse config file: {}", e)})
                        }
                    }
                } else {
                    return serde_json::json!({"error": "Missing 'config' or 'path' parameter"});
                };

                let (get_tx, get_rx) = tokio::sync::oneshot::channel();
                if self
                    .memory_graph_tx
                    .send(MemoryGraphMessage::GetMcpConfig { reply_to: get_tx })
                    .await
                    .is_err()
                {
                    return serde_json::json!({"error": "MemoryGraph actor not available"});
                }
                let existing_servers = match get_rx.await {
                    Ok(Ok(srv)) => srv,
                    Ok(Err(e)) => {
                        return serde_json::json!({"error": format!("Failed to get existing config: {}", e)})
                    }
                    Err(_) => {
                        return serde_json::json!({"error": "MemoryGraph actor response error"})
                    }
                };

                let imported_names: std::collections::HashSet<&str> =
                    servers.iter().map(|s| s.name.as_str()).collect();

                for existing in &existing_servers {
                    if !imported_names.contains(existing.name.as_str()) {
                        tracing::info!(
                            "Coordinator: removing stale MCP server '{}' from import",
                            existing.name
                        );
                        let (del_tx, del_rx) = tokio::sync::oneshot::channel();
                        if self
                            .memory_graph_tx
                            .send(MemoryGraphMessage::SetConfig {
                                key: format!("mcp.server.{}", existing.name),
                                value: serde_json::Value::Null,
                                reply_to: del_tx,
                            })
                            .await
                            .is_err()
                        {
                            return serde_json::json!({"error": "MemoryGraph actor not available"});
                        }
                        if let Err(e) = del_rx.await {
                            tracing::warn!(
                                "Coordinator: failed to delete stale server '{}': {}",
                                existing.name,
                                e
                            );
                        }
                    }
                }

                for server in &servers {
                    let entry_json =
                        serde_json::to_value(server).unwrap_or(serde_json::Value::Null);
                    let (tx, rx) = tokio::sync::oneshot::channel();
                    if self
                        .memory_graph_tx
                        .send(MemoryGraphMessage::SetConfig {
                            key: format!("mcp.server.{}", server.name),
                            value: entry_json,
                            reply_to: tx,
                        })
                        .await
                        .is_err()
                    {
                        return serde_json::json!({"error": "MemoryGraph actor not available"});
                    }
                    if let Err(e) = rx.await {
                        return serde_json::json!({"error": format!("Failed to save server '{}': {}", server.name, e)});
                    }
                }

                let (tx, rx) = tokio::sync::oneshot::channel();
                if self
                    .memory_graph_tx
                    .send(MemoryGraphMessage::GetMcpConfig { reply_to: tx })
                    .await
                    .is_err()
                {
                    return serde_json::json!({"error": "MemoryGraph actor not available"});
                }
                match rx.await {
                    Ok(Ok(servers)) => {
                        let configs: Vec<spire_core::mcp::client::McpServerConfig> = servers
                            .into_iter()
                            .filter_map(|entry| {
                                let transport = if let Some(url) = entry.url {
                                    spire_core::mcp::client::TransportConfig::Http {
                                        url, headers: entry.headers.unwrap_or_default(),
                                    }
                                } else if let Some(command) = entry.command {
                                    spire_core::mcp::client::TransportConfig::Stdio {
                                        command, args: entry.args, env: entry.env.unwrap_or_default(),
                                    }
                                } else {
                                    tracing::warn!("Coordinator: MCP server '{}' has no transport config, skipping", entry.name);
                                    return None;
                                };
                                Some(spire_core::mcp::client::McpServerConfig {
                                    name: entry.name, transport, autostart: entry.autostart,
                                build_type: None,
                                })
                            })
                            .collect();

                        let (tx, rx) = tokio::sync::oneshot::channel();
                        if self
                            .mcp_client_tx
                            .send(McpClientMessage::LoadConfigFromGraph {
                                servers: configs,
                                reply_to: tx,
                            })
                            .await
                            .is_err()
                        {
                            return serde_json::json!({"error": "McpClient actor not available"});
                        }
                        let _ = rx.await;

                        let (tx, rx) = tokio::sync::oneshot::channel();
                        if self
                            .mcp_client_tx
                            .send(McpClientMessage::ConnectAll { reply_to: tx })
                            .await
                            .is_err()
                        {
                            return serde_json::json!({"error": "McpClient actor not available"});
                        }
                        let _ = tokio::time::timeout(std::time::Duration::from_secs(5), rx).await;

                        serde_json::json!({"success": true})
                    }
                    Ok(Err(e)) => serde_json::json!({"error": e.to_string()}),
                    Err(_) => serde_json::json!({"error": "MemoryGraph actor response error"}),
                }
            }
            "mcp/config/save" => {
                let name = params
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                if name.is_empty() {
                    return serde_json::json!({"error": "Missing 'name' parameter"});
                }
                let entry = McpServerConfigEntry {
                    name: name.clone(),
                    command: params
                        .get("command")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string()),
                    args: params
                        .get("args")
                        .and_then(|v| v.as_array())
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                                .collect()
                        })
                        .unwrap_or_default(),
                    env: params.get("env").and_then(|v| v.as_object()).map(|obj| {
                        let mut map = std::collections::HashMap::new();
                        for (k, v) in obj {
                            if let Some(val) = v.as_str() {
                                map.insert(k.clone(), val.to_string());
                            }
                        }
                        map
                    }),
                    url: params
                        .get("url")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string()),
                    headers: params
                        .get("headers")
                        .and_then(|v| v.as_object())
                        .map(|obj| {
                            let mut map = std::collections::HashMap::new();
                            for (k, v) in obj {
                                if let Some(val) = v.as_str() {
                                    map.insert(k.clone(), val.to_string());
                                }
                            }
                            map
                        }),
                    autostart: params
                        .get("autostart")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(true),
                };
                let entry_json = serde_json::to_value(entry).unwrap_or(serde_json::Value::Null);
                let (tx, rx) = tokio::sync::oneshot::channel();
                if self
                    .memory_graph_tx
                    .send(MemoryGraphMessage::SetConfig {
                        key: format!("mcp.server.{}", name),
                        value: entry_json,
                        reply_to: tx,
                    })
                    .await
                    .is_err()
                {
                    return serde_json::json!({"error": "MemoryGraph actor not available"});
                }
                match rx.await {
                    Ok(Ok(())) => {
                        let (tx, rx) = tokio::sync::oneshot::channel();
                        if self
                            .memory_graph_tx
                            .send(MemoryGraphMessage::GetMcpConfig { reply_to: tx })
                            .await
                            .is_err()
                        {
                            return serde_json::json!({"error": "MemoryGraph actor not available"});
                        }
                        match rx.await {
                            Ok(Ok(servers)) => {
                                let configs: Vec<spire_core::mcp::client::McpServerConfig> = servers.into_iter().filter_map(|entry| {
                                    let transport = if let Some(url) = entry.url { spire_core::mcp::client::TransportConfig::Http { url, headers: entry.headers.unwrap_or_default() } }
                                    else if let Some(command) = entry.command { spire_core::mcp::client::TransportConfig::Stdio { command, args: entry.args, env: entry.env.unwrap_or_default() } }
                                    else { tracing::warn!("Coordinator: MCP server '{}' has no transport config, skipping", entry.name); return None; };
                                    Some(spire_core::mcp::client::McpServerConfig { name: entry.name, transport, autostart: entry.autostart, build_type: None })
                                }).collect();
                                let configs = Self::with_device_mcp_configs(configs);

                                let (tx, rx) = tokio::sync::oneshot::channel();
                                if self
                                    .mcp_client_tx
                                    .send(McpClientMessage::LoadConfigFromGraph {
                                        servers: configs,
                                        reply_to: tx,
                                    })
                                    .await
                                    .is_err()
                                {
                                    return serde_json::json!({"error": "McpClient actor not available"});
                                }
                                let _ = rx.await;
                                let (tx, rx) = tokio::sync::oneshot::channel();
                                if self
                                    .mcp_client_tx
                                    .send(McpClientMessage::ConnectAll { reply_to: tx })
                                    .await
                                    .is_err()
                                {
                                    return serde_json::json!({"error": "McpClient actor not available"});
                                }
                                let _ = tokio::time::timeout(std::time::Duration::from_secs(5), rx)
                                    .await;
                                serde_json::json!({"success": true})
                            }
                            Ok(Err(e)) => serde_json::json!({"error": e.to_string()}),
                            Err(_) => {
                                serde_json::json!({"error": "MemoryGraph actor response error"})
                            }
                        }
                    }
                    Ok(Err(e)) => serde_json::json!({"error": e.to_string()}),
                    Err(_) => serde_json::json!({"error": "MemoryGraph actor response error"}),
                }
            }
            "mcp/config/delete" => {
                let name = params
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                if name.is_empty() {
                    return serde_json::json!({"error": "Missing 'name' parameter"});
                }
                let (tx, rx) = tokio::sync::oneshot::channel();
                if self
                    .memory_graph_tx
                    .send(MemoryGraphMessage::SetConfig {
                        key: format!("mcp.server.{}", name),
                        value: serde_json::Value::Null,
                        reply_to: tx,
                    })
                    .await
                    .is_err()
                {
                    return serde_json::json!({"error": "MemoryGraph actor not available"});
                }
                match rx.await {
                    Ok(Ok(())) => {
                        let (tx, rx) = tokio::sync::oneshot::channel();
                        if self
                            .memory_graph_tx
                            .send(MemoryGraphMessage::GetMcpConfig { reply_to: tx })
                            .await
                            .is_err()
                        {
                            return serde_json::json!({"error": "MemoryGraph actor not available"});
                        }
                        match rx.await {
                            Ok(Ok(servers)) => {
                                let configs: Vec<spire_core::mcp::client::McpServerConfig> = servers.into_iter().filter_map(|entry| {
                                    let transport = if let Some(url) = entry.url { spire_core::mcp::client::TransportConfig::Http { url, headers: entry.headers.unwrap_or_default() } }
                                    else if let Some(command) = entry.command { spire_core::mcp::client::TransportConfig::Stdio { command, args: entry.args, env: entry.env.unwrap_or_default() } }
                                    else { tracing::warn!("Coordinator: MCP server '{}' has no transport config, skipping", entry.name); return None; };
                                    Some(spire_core::mcp::client::McpServerConfig { name: entry.name, transport, autostart: entry.autostart, build_type: None })
                                }).collect();
                                let configs = Self::with_device_mcp_configs(configs);

                                let (tx, rx) = tokio::sync::oneshot::channel();
                                if self
                                    .mcp_client_tx
                                    .send(McpClientMessage::LoadConfigFromGraph {
                                        servers: configs,
                                        reply_to: tx,
                                    })
                                    .await
                                    .is_err()
                                {
                                    return serde_json::json!({"error": "McpClient actor not available"});
                                }
                                let _ = rx.await;
                                let (tx, rx) = tokio::sync::oneshot::channel();
                                if self
                                    .mcp_client_tx
                                    .send(McpClientMessage::ConnectAll { reply_to: tx })
                                    .await
                                    .is_err()
                                {
                                    return serde_json::json!({"error": "McpClient actor not available"});
                                }
                                let _ = tokio::time::timeout(std::time::Duration::from_secs(5), rx)
                                    .await;
                                serde_json::json!({"success": true})
                            }
                            Ok(Err(e)) => serde_json::json!({"error": e.to_string()}),
                            Err(_) => {
                                serde_json::json!({"error": "MemoryGraph actor response error"})
                            }
                        }
                    }
                    Ok(Err(e)) => serde_json::json!({"error": e.to_string()}),
                    Err(_) => serde_json::json!({"error": "MemoryGraph actor response error"}),
                }
            }

            // ── Ping / Health ──
            "plan/create" => {
                let goal = params
                    .get("goal")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                if goal.is_empty() {
                    return serde_json::json!({"error": "Missing 'goal' parameter"});
                }
                // Project root (from project/open via the shared state). Used so
                // the LLM generates paths under the real project, not the CWD.
                // Prefer an explicit `workspace_root` param; fall back to the
                // FFI-shared project root (the FFI previously injected this).
                let workspace_root = params
                    .get("workspace_root")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        self.ffi_state.as_ref().and_then(|s| {
                            s.project_root
                                .lock()
                                .unwrap()
                                .as_ref()
                                .map(|p| p.to_string_lossy().to_string())
                        })
                    })
                    .unwrap_or_default();
                let scope = params
                    .get("scope")
                    .and_then(|v| v.as_str())
                    .unwrap_or("project");
                let scope_val = if scope == "subproject" {
                    params.get("scope_path").and_then(|v| v.as_str()).map(|p| crate::subsystems::planning::plan_orchestrator::ModificationScope::Subproject { path: p.to_string() })
                } else {
                    Some(crate::subsystems::planning::plan_orchestrator::ModificationScope::Project)
                };
                let (tx, rx) = tokio::sync::oneshot::channel();
                if self
                    .plan_orchestrator_tx
                    .send(PlanOrchestratorMessage::CreatePlan {
                        goal,
                        intent_name: Some("modification".to_string()),
                        parameters: std::collections::HashMap::new(),
                        scope: scope_val,
                        workspace_root: if workspace_root.is_empty() {
                            None
                        } else {
                            Some(workspace_root)
                        },
                        reply_to: tx,
                    })
                    .await
                    .is_err()
                {
                    return serde_json::json!({"error": "PlanOrchestrator not available"});
                }
                match rx.await {
                    Ok(Ok(plan)) => serde_json::to_value(plan)
                        .unwrap_or(serde_json::json!({"error": "Serialization error"})),
                    Ok(Err(e)) => {
                        serde_json::json!({"error": format!("Plan creation failed: {}", e)})
                    }
                    Err(e) => {
                        serde_json::json!({"error": format!("PlanOrchestrator response error: {}", e)})
                    }
                }
            }

            "plan/approve" => {
                let plan_id = params
                    .get("plan_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                if plan_id.is_empty() {
                    return serde_json::json!({"error": "Missing 'plan_id' parameter"});
                }
                let (tx, rx) = tokio::sync::oneshot::channel();
                if self
                    .plan_orchestrator_tx
                    .send(PlanOrchestratorMessage::ApprovePlan {
                        plan_id,
                        reply_to: tx,
                    })
                    .await
                    .is_err()
                {
                    return serde_json::json!({"error": "PlanOrchestrator not available"});
                }
                match rx.await {
                    Ok(Ok(())) => serde_json::json!({"ok": true}),
                    Ok(Err(e)) => {
                        serde_json::json!({"error": format!("Plan approval failed: {}", e)})
                    }
                    Err(e) => {
                        serde_json::json!({"error": format!("PlanOrchestrator response error: {}", e)})
                    }
                }
            }

            "ping" => {
                serde_json::json!({"pong": true})
            }

            // Compile-error fix proposal for ONE file (driver of the UI's
            // "Fix Errors" review flow). Read-only: writes nothing.
            "build/fixPropose" => {
                let root = params.get("root").and_then(|v| v.as_str()).unwrap_or("");
                let file = params
                    .get("file")
                    .and_then(|v| v.as_str())
                    .or_else(|| params.get("path").and_then(|v| v.as_str()))
                    .unwrap_or("");
                self.propose_compile_fix(root, file).await
            }

            // ── Unknown method ──
            _ => {
                serde_json::json!({"error": format!("Method not found: {}", method)})
            }
        }
    }

    /// Narrow the advertised tool set to the capture workflow — board or chip.
    ///
    /// [`CAPTURE_TOOLS`](crate::actors::platform_tools::CAPTURE_TOOLS) is the list the guidance
    /// names; this is the filter that makes it the *only* surface a capture sees. Without it the
    /// model had `filesystem_list`, `workspace/getFolders`, `rag/list-domains` and
    /// `terminal_execute` on offer and spent the loop exploring this repository instead of
    /// researching a board.
    fn capture_tool_surface(
        tools: Vec<spire_core::actors::messages::ToolInfo>,
    ) -> Vec<spire_core::actors::messages::ToolInfo> {
        tools
            .into_iter()
            .filter(|ti| crate::actors::platform_tools::CAPTURE_TOOLS.contains(&ti.name.as_str()))
            .collect()
    }

    /// Narrow the advertised tool set to the component-authoring workflow.
    ///
    /// [`COMPONENT_CREATE_TOOLS`](crate::actors::platform_tools::COMPONENT_CREATE_TOOLS) is the
    /// list the guidance names; this filter makes it the only surface a `component/create` turn
    /// sees. It is a separate surface from a capture on purpose: the component tools write a
    /// library (and prove it with a host test), while `platform/write` writes the platform
    /// catalogue — offering both would let one flow write the other's artifact.
    fn component_create_tool_surface(
        tools: Vec<spire_core::actors::messages::ToolInfo>,
    ) -> Vec<spire_core::actors::messages::ToolInfo> {
        tools
            .into_iter()
            .filter(|ti| {
                crate::actors::platform_tools::COMPONENT_CREATE_TOOLS.contains(&ti.name.as_str())
            })
            .collect()
    }

    /// Narrow the advertised tool set to the application-authoring workflow.
    ///
    /// [`APPLICATION_CREATE_TOOLS`](crate::actors::platform_tools::APPLICATION_CREATE_TOOLS) is the
    /// list the guidance names; this filter makes it the only surface an `application/create` turn
    /// sees. It is its own surface because an application turn writes a **composition** — neither a
    /// platform entry (`platform/write`) nor a library component (`idf_add_component`) — and offering
    /// another flow's writer is how one flow ends up writing another flow's artifact.
    fn application_create_tool_surface(
        tools: Vec<spire_core::actors::messages::ToolInfo>,
    ) -> Vec<spire_core::actors::messages::ToolInfo> {
        tools
            .into_iter()
            .filter(|ti| {
                crate::actors::platform_tools::APPLICATION_CREATE_TOOLS.contains(&ti.name.as_str())
            })
            .collect()
    }

    /// The reply for a turn the loop could not finish — typically the cap reached on a
    /// tool-calling round, whose text is empty.
    ///
    /// A capture that ran out of steps must still tell the user what to do next; the capture
    /// path's empty string is what the "Add board does nothing" report saw. A chip capture asks
    /// for the chip it never had, a board capture for the board, and a component flow for what it
    /// is missing — the kind, before the add; the code, after it (`Filling` names the component,
    /// because that is the one thing the person does not have to repeat); the record's audit, once
    /// the fill is kept.
    fn unfinished_turn_message(
        capture_turn: bool,
        chip_capture: bool,
        component_flow: &Option<ComponentFlow>,
        application_flow: Option<ApplicationFlow>,
    ) -> String {
        // The application flow first: it is its own gate, so a turn that belongs to it never also
        // belongs to a capture or a component.
        if let Some(flow) = application_flow {
            return match flow {
                ApplicationFlow::Describing => {
                    "I ran out of steps before the application was read into a brief. Tell me what \
                     it should do — and which board it runs on — and I'll continue."
                        .to_string()
                }
                ApplicationFlow::Briefed => {
                    "I ran out of steps before the composition was made. The brief is ready; tell \
                     me which board to build it for and I'll compose it."
                        .to_string()
                }
            };
        }
        if let Some(flow) = component_flow {
            if let Some((name, _, _)) = flow.filling() {
                format!(
                    "I ran out of steps before `{name}`'s code was written and its host test \
                     passed. Tell me what it should do — or what it got wrong — and I'll keep \
                     filling it."
                )
            } else if let Some((name, _, _)) = flow.auditing() {
                // The fill landed; what is missing is the read that says whether the record the
                // fill left can be followed. `idf_component_audit` is the one call that answers it,
                // so the message names the component and the call rather than asking a question.
                format!(
                    "I ran out of steps before `{name}`'s record was audited. Its fill was kept — \
                     the code passed the component's own host test — and `idf_component_audit` is \
                     what says whether the record can be followed. Ask me to audit `{name}` and I'll \
                     finish the step."
                )
            } else {
                "I ran out of steps before the component was created. Tell me what it should be \
                 — a driver (the part and its bus) or a library (what the code computes) — and \
                 I'll continue."
                    .to_string()
            }
        } else if capture_turn && chip_capture {
            "I ran out of steps before the chip was captured. Tell me which chip you want to \
             capture and I'll continue."
                .to_string()
        } else if capture_turn {
            "I ran out of steps before the board was captured. Tell me which board you want to \
             capture — and, if you know it, the chip — and I'll continue."
                .to_string()
        } else {
            "I couldn't finish that in one turn. Could you add a little more detail about what you \
             need?"
                .to_string()
        }
    }

    /// Classify an LLM reply as either a set of tool calls to execute or the final
    /// text to show the user.
    ///
    /// `CompleteWithTools` can hand back three structures: a native message object with
    /// a non-empty `tool_calls` array; the same JSON with `tool_calls` synthesised
    /// from DSML/XML markup (spire-core already tried this); or a plain-text answer.
    /// As a last resort we re-run the XML parser here for any DSML the client left
    /// in the raw text, so a markup form never reaches the user verbatim.
    fn tool_calls_or_text(response: &str) -> (Vec<serde_json::Value>, String) {
        if let Ok(json_msg) = serde_json::from_str::<serde_json::Value>(response) {
            if let Some(calls) = json_msg.get("tool_calls").and_then(|t| t.as_array()) {
                if !calls.is_empty() {
                    return (calls.clone(), String::new());
                }
            }
            if let Some(content) = json_msg.get("content").and_then(|c| c.as_str()) {
                return (Vec::new(), content.to_string());
            }
            return (Vec::new(), response.to_string());
        }
        if let Some(calls) = Self::parse_xml_tool_calls(response) {
            return (calls, String::new());
        }
        (Vec::new(), response.to_string())
    }

    /// **The `createProject/*` doors, dispatched for the chat loop.**
    ///
    /// The UI reaches these through `route_request`'s `match method`; a model reaches them through
    /// [`Self::execute_tool_calls`]. Both call the **same handlers**, so a button and a tool call
    /// cannot create two different applications — the only thing this adds is the name test, because
    /// the registry's handlers know nothing about creating a project.
    ///
    /// `None` for a name this does not own, so a caller can fall through rather than be told
    /// "unknown build tool" about a tool the model was just offered.
    async fn dispatch_create_project(
        &self,
        name: &str,
        params: &serde_json::Value,
    ) -> Option<serde_json::Value> {
        Some(match name {
            "createProject/Plan" => self.handle_create_project_plan(params).await,
            "createProject/GeneratePlan" => self.handle_create_project_generate_plan(params).await,
            "createProject/Scaffold" => self.handle_create_project_scaffold(params).await,
            "createProject/Fill" => self.handle_create_project_fill(params).await,
            "createProject/GenerateSpec" => self.handle_create_project_generate_spec(params).await,
            "createProject/BriefApplication" => {
                self.handle_create_project_brief_application(params).await
            }
            "createProject/ComposeApplication" => {
                self.handle_create_project_compose_application(params).await
            }
            "createProject/ParseComposition" => {
                Self::handle_create_project_parse_composition(params)
            }
            "createProject/RepairFromBuild" => {
                self.handle_create_project_repair_from_build(params).await
            }
            "createProject/VerifyApplication" => self.handle_verify_application(params).await,
            "createProject/FinalizeManifest" => Self::finalize_manifest(params),
            "createProject/BuildComposition" => self.handle_build_composition(params).await,
            "createProject/GenerateCode" => self.handle_create_project_generate_code(params).await,
            "createProject/ExecutePlan" => self.handle_create_project_execute_plan(params).await,
            "createProject/ExecuteStep" => self.handle_create_project_execute_step(params).await,
            _ => return None,
        })
    }

    /// The tools that another actor **advertises** — the build manager lists them in
    /// `tool_definitions()` — but the coordinator **answers**, because their planning leg needs the
    /// LLM actor, which the build manager does not own.
    ///
    /// [`handle_message`](Self::handle_message) already intercepts these names in `tools/call`, which
    /// is how the UI reaches them. The chat loop has to come through the same door: left to the
    /// registry, a tool the model was just offered comes back "Unknown build tool".
    fn is_coordinator_tool(name: &str) -> bool {
        // **The `createProject/*` doors** are answered here too, and by prefix rather than one at a
        // time: the authoring flow offers the whole set to the model, and a door it was given must
        // not come back "Unknown build tool". [`Self::dispatch_create_project`] is the list.
        if name.starts_with("createProject/") {
            return true;
        }
        matches!(
            name,
            "build_autofix"
                | "modify_code"
                | "idf_component_edit"
                | "idf_component_history"
                // The record verbs read and write a component's **record**, and which store that is
                // depends on the root (`component_graph_for`): the library's own store for a
                // library, the project graph for an application's components. The registry's
                // handlers hold only the project graph, so a chat turn about a component in the
                // library would answer `GraphDb not initialized` — the same bug the sheet's buttons
                // had. Routing them here keeps one door for the button and the model. The revision
                // is one of them because it writes what the three checks read.
                | "idf_component_audit"
                | "idf_component_repair"
                | "idf_component_spec"
        )
    }

    /// Execute every tool call in `tool_calls`, emitting start/result/error events,
    /// and return one `{tool_call_id, tool_name, result|error}` record per call.
    /// Routing mirrors the chat dispatcher: extension tools, project tools, then
    /// the registry/MCP router for everything else.
    async fn execute_tool_calls(&self, tool_calls: &[serde_json::Value]) -> Vec<serde_json::Value> {
        let mut tool_results: Vec<serde_json::Value> = Vec::new();
        for tc in tool_calls {
            let function_name = tc["function"]["name"].as_str().unwrap_or("unknown");
            let function_args: serde_json::Value = tc["function"]["arguments"]
                .as_str()
                .and_then(|s| serde_json::from_str(s).ok())
                .unwrap_or(serde_json::Value::Null);
            let tool_call_id = tc["id"].as_str().unwrap_or("call_unknown");
            tracing::info!(
                "Coordinator: executing tool call: {} with args: {:?}",
                function_name,
                function_args
            );
            self.send_tool_event("start", &serde_json::json!({
                "tool_name": function_name, "args": function_args, "tool_call_id": tool_call_id, "timestamp": chrono::Utc::now().to_rfc3339(),
            })).await;
            let is_vsc_tool = function_name.starts_with("workspace/")
                || function_name.starts_with("document/")
                || function_name.starts_with("diagnostics/")
                || function_name.starts_with("git/")
                || function_name.starts_with("symbols/");
            let is_project_tool = function_name.starts_with("project/");
            let tool_start = std::time::Instant::now();
            let tool_result: Result<serde_json::Value, String> =
                if Self::is_coordinator_tool(function_name) {
                    // A tool the coordinator answers itself (see `is_coordinator_tool`). The name is
                    // dispatched exactly as `handle_message`'s `tools/call` intercept dispatches it, so
                    // the UI's path and the chat loop's path cannot drift apart.
                    let result = match function_name {
                        "build_autofix" => self.handle_build_autofix(&function_args).await,
                        "modify_code" => self.handle_modify_code(&function_args).await,
                        "idf_component_edit" => {
                            self.handle_idf_component_edit(&function_args).await
                        }
                        // Dispatched exactly as `handle_message`'s `tools/call` intercept
                        // dispatches them, so the sheet's button and the model's call read the
                        // same store.
                        "idf_component_audit" | "idf_component_repair" | "idf_component_spec" => {
                            self.handle_idf_component_record(function_name, &function_args)
                                .await
                        }
                        // **The project-authoring doors**, dispatched by the same list the UI's
                        // `route_request` uses, so a model's call and a button cannot diverge.
                        name if name.starts_with("createProject/") => self
                            .dispatch_create_project(name, &function_args)
                            .await
                            .unwrap_or_else(|| {
                                serde_json::json!({
                                    "error": format!("unknown createProject tool: {name}")
                                })
                            }),
                        _ => self.handle_idf_component_history(&function_args).await,
                    };
                    Ok(result)
                } else if is_vsc_tool {
                    self.call_extension_tool(function_name, &function_args)
                        .await
                } else if is_project_tool {
                    let (tx, rx) = tokio::sync::oneshot::channel();
                    if self
                        .project_query_tx
                        .send(ProjectQueryMessage::CallTool {
                            tool: function_name.to_string(),
                            args: function_args.clone(),
                            reply_to: tx,
                        })
                        .await
                        .is_ok()
                    {
                        match rx.await {
                            Ok(result) => Ok(result),
                            Err(e) => Err(format!("ProjectQuery actor response error: {}", e)),
                        }
                    } else {
                        Err("ProjectQuery actor not available".to_string())
                    }
                } else {
                    // Everything else is a **registry** tool (`search/web`,
                    // `registry/*`, `build_*`, `platform/*`, …). The router is the one
                    // dispatcher that knows both the registry and the MCP servers — it
                    // falls back to MCP for names it does not own — so sending straight
                    // to `mcp_client_tx` would make every advertised registry tool
                    // uncallable from chat.
                    let (tool_tx, tool_rx) = tokio::sync::oneshot::channel();
                    if self
                        .tools_tx
                        .send(ToolsMessage::CallTool {
                            tool: function_name.to_string(),
                            args: function_args.clone(),
                            reply_to: tool_tx,
                        })
                        .await
                        .is_ok()
                    {
                        match tool_rx.await {
                            Ok(Ok(result)) => Ok(result),
                            Ok(Err(e)) => Err(e.to_string()),
                            Err(_) => Err("Tools actor response error".to_string()),
                        }
                    } else {
                        Err("Tools actor not available".to_string())
                    }
                };
            let tool_duration_ms = tool_start.elapsed().as_millis() as u64;
            match &tool_result {
                Ok(result) => {
                    self.send_tool_event("result", &serde_json::json!({
                        "tool_name": function_name, "result": result, "duration_ms": tool_duration_ms, "tool_call_id": tool_call_id,
                    })).await;
                    tool_results.push(serde_json::json!({"tool_call_id": tool_call_id, "tool_name": function_name, "result": result}));
                }
                Err(e) => {
                    self.send_tool_event("error", &serde_json::json!({
                        "tool_name": function_name, "error": e, "duration_ms": tool_duration_ms, "tool_call_id": tool_call_id,
                    })).await;
                    tool_results.push(serde_json::json!({"tool_call_id": tool_call_id, "tool_name": function_name, "error": e.to_string()}));
                }
            }
            // `platforms/reload` does NOT end the capture here. Its handler returns `ok` even for
            // a bare reload, and even when the named board did not resolve (it reports
            // `profile_error` but stays `ok`), so an early or exploratory reload used to drop a
            // live capture back to ordinary chat mid-flight. The capture ends in the tool loop,
            // once the turn writes a board and then answers.
        }
        tool_results
    }

    /// Parse XML/Claude-format tool calls from a response content string.
    fn parse_xml_tool_calls(content: &str) -> Option<Vec<serde_json::Value>> {
        // Every real tool call carries an `invoke` tag; bail early on prose.
        if !content.contains("invoke") {
            return None;
        }

        // DeepSeek emits `<｜DSML｜invoke …>`; observed output also uses doubled
        // full-width pipes and a space (`<｜｜DSML｜｜ invoke …>`), and some models
        // drop the prefix entirely (`<invoke …>`). The optional prefix tolerates
        // all three, plus ASCII pipes.
        const PFX: &str = r"(?:[｜|]{1,2}DSML[｜|]{1,2}\s*)?";

        let invoke_re = Regex::new(
            r#"(?s)<@P@invoke\s+name\s*=\s*"([^"]+)"\s*>(.*?)</@P@invoke>"#
                .replace("@P@", PFX)
                .as_str(),
        )
        .ok()?;

        let mut tool_calls = Vec::new();
        let mut call_id_counter = 0u64;

        // Constant pattern — compiled once, outside the per-invoke loop.
        let param_re = Regex::new(
            r#"(?s)<@P@parameter\s+name\s*=\s*"([^"]+)"(?:\s+string\s*=\s*"(true|false)")?\s*>(.*?)</@P@parameter>"#.replace("@P@", PFX).as_str()
        ).ok()?;

        for cap in invoke_re.captures_iter(content) {
            let function_name = cap.get(1)?.as_str().to_string();
            let params_body = cap.get(2)?.as_str();

            let mut args = serde_json::Map::new();
            for param_cap in param_re.captures_iter(params_body) {
                let param_name = param_cap.get(1)?.as_str().to_string();
                let param_value = param_cap.get(3)?.as_str().to_string();
                args.insert(param_name, serde_json::json!(param_value));
            }

            call_id_counter += 1;
            tool_calls.push(serde_json::json!({
                "id": format!("call_xml_{}", call_id_counter),
                "type": "function",
                "function": {
                    "name": function_name,
                    "arguments": serde_json::to_string(&args).unwrap_or_else(|_| "{}".to_string()),
                }
            }));
        }

        if tool_calls.is_empty() {
            None
        } else {
            Some(tool_calls)
        }
    }
}

// ============================================================================
// FFI-inline RPC handlers — moved from `ffi.rs::process_json_request` so ALL
// method routing lives in this one router. They require the app-only dispatch
// deps attached via `CoordinatorMessage::SetFfiDeps` (typed senders + shared state).
// ============================================================================

impl CoordinatorActor {
    /// Borrow the app-only dispatch deps (typed senders + shared state). `None` in
    /// the standalone binary, whose extension flow uses the tools/ methods.
    fn ffi_deps(&self) -> Result<(&CoordinatorFfiDeps, &FfiSharedState), &'static str> {
        match (&self.ffi, &self.ffi_state) {
            (Some(d), Some(s)) => Ok((d.as_ref(), s.as_ref())),
            _ => Err("FFI dispatch deps not attached (standalone binary)"),
        }
    }

    /// Whether two roots name the same directory — canonicalised when they exist, compared
    /// literally otherwise (a root that has not been created yet has nothing to resolve).
    fn same_root(a: &std::path::Path, b: &std::path::Path) -> bool {
        let canon = |p: &std::path::Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
        canon(a) == canon(b)
    }

    /// The graph that holds `root`'s component specs and edit history.
    ///
    /// The library keeps its own store (`<libraryRoot>/.spire/data`), so Foundation can show
    /// contract state, the last edit and the gate **before any project is open**; every other root
    /// is the open project's graph. The two are exclusive when the library itself is the open
    /// project: `project/open` takes that store for the project graph (after releasing the library
    /// graph, since a SeleneDB store has one writer lock), and while it holds it the project graph
    /// is the only handle allowed on that store — so routing follows the open project rather than
    /// assuming one store per screen.
    ///
    /// The library store is opened **lazily**, on the first access that needs it, and `Initialize`
    /// is a no-op for a directory this actor already holds, so repeated accesses cost one message
    /// rather than one recovery. A store that cannot be opened falls back to the project graph,
    /// which is the pre-library-graph behaviour (the tree still fills the list; the record is
    /// simply absent) rather than a read that refuses to answer.
    ///
    /// **Both directions of the record come through here.** The history and the audit/repair/backfill
    /// verbs read it; a fill (`idf_component_edit`) and a contract revision (`idf_component_spec`) write
    /// it. A record written through one graph and read through another is a record nobody sees, so the
    /// store is chosen once — by the root, never by the caller — for every door.
    async fn component_graph_for(
        &self,
        root: &std::path::Path,
    ) -> mpsc::Sender<MemoryGraphMessage> {
        // Canonicalised once, here, and every comparison and path below taken from the result — the
        // comparisons already canonicalise, and what they did not do was carry it forward. A root that
        // arrived from the environment (`SPIRE_LIBRARY_ROOT`, as the UI passes it) and one that
        // arrived from `library_root()` (as an omitted tool argument resolves) are two spellings of
        // one directory on macOS, and this actor keys a store by the path it was handed: the second
        // `Initialize` for the same store then fails on the one-writer lock and falls back to the
        // project graph, which answers `GraphDb not initialized` for a record the library does hold.
        let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
        let library_root = crate::library::library_root();
        if !Self::same_root(&root, &library_root) {
            return self.memory_graph_tx.clone();
        }
        let open_project = self
            .ffi_state
            .as_ref()
            .and_then(|state| state.project_root.lock().ok().and_then(|root| root.clone()));
        if let Some(open) = open_project {
            if Self::same_root(&open, &root) {
                return self.memory_graph_tx.clone();
            }
        }
        let Some(library_graph) = self.ffi.as_ref().map(|d| d.library_graph_tx.clone()) else {
            return self.memory_graph_tx.clone();
        };
        // A missing library has no `components/` to describe and no store to read; creating the
        // store under it would invent the library directory itself.
        if !root.is_dir() {
            return self.memory_graph_tx.clone();
        }
        let data_dir = root.join(".spire").join("data");
        if std::fs::create_dir_all(&data_dir).is_err() {
            return self.memory_graph_tx.clone();
        }
        let (t, r) = tokio::sync::oneshot::channel();
        if library_graph
            .send(MemoryGraphMessage::Initialize {
                data_dir: data_dir.clone(),
                reply_to: t,
            })
            .await
            .is_err()
        {
            return self.memory_graph_tx.clone();
        }
        match r.await {
            Ok(Ok(())) => library_graph,
            Ok(Err(e)) => {
                tracing::warn!(
                    "[COORDINATOR] library graph unavailable at {} ({}); reading the project graph instead",
                    data_dir.display(),
                    e
                );
                self.memory_graph_tx.clone()
            }
            Err(e) => {
                tracing::warn!(
                    "[COORDINATOR] library graph init lost at {} ({}); reading the project graph instead",
                    data_dir.display(),
                    e
                );
                self.memory_graph_tx.clone()
            }
        }
    }

    /// Open + analyze a project directory. Sets the shared project root and
    /// analysis, bootstraps per-project graph/MCP/project actors, and returns
    /// the Swift-structured ProjectInfo.
    async fn handle_project_open(&self, params: &serde_json::Value) -> serde_json::Value {
        let (deps, ffi_state) = match self.ffi_deps() {
            Ok(d) => d,
            Err(e) => return serde_json::json!({"error": e}),
        };

        let root = params
            .get("root")
            .and_then(|v| v.as_str())
            .map(PathBuf::from);
        let root = match root {
            Some(r) if !r.as_os_str().is_empty() => r,
            _ => return serde_json::json!({"error": "Missing root"}),
        };

        // Guard against opening the user's home directory (or the filesystem
        // root) — scanning them hangs for minutes.
        let root_canon = root.canonicalize().unwrap_or_else(|_| root.clone());
        let is_root_dir = root_canon.as_os_str() == std::ffi::OsStr::new("/");
        let is_home = std::env::var("HOME")
            .ok()
            .map(|h| {
                let hp = PathBuf::from(h);
                let hc = hp.canonicalize().unwrap_or(hp);
                root_canon == hc
            })
            .unwrap_or(false);
        if is_root_dir || is_home {
            return serde_json::json!({
                "error": "Please choose a project directory, not your home directory"
            });
        }
        if !root.exists() {
            if let Err(e) = std::fs::create_dir_all(&root) {
                return serde_json::json!({
                    "error": format!("Failed to create project dir {}: {}", root.display(), e)
                });
            }
            tracing::info!("project/open: created {}", root.display());
        }

        // Auto-descend wrapper directories (double-nesting artifact from
        // scaffolding <name> into a folder already named <name>).
        let root = resolve_project_root(&root);

        match self
            .bootstrap_project(deps, ffi_state, &root, true, true)
            .await
        {
            Ok(analysis) => {
                *ffi_state.analysis.lock().unwrap() = Some(analysis.clone());
                *ffi_state.project_root.lock().unwrap() = Some(root.clone());
                // Keep ProjectBuildActor's root in sync so relative build paths
                // resolve against the newly-opened project.
                let _ = deps
                    .project_build_tx
                    .clone()
                    .send(ProjectBuildMessage::SetProjectRoot { root: root.clone() })
                    .await;
                // Populate first-class target nodes so the graph can be queried
                // via project/getBuildTarget (deps/platform/files).
                let _ =
                    populate_target_graph(deps.memory_graph_tx.clone(), &analysis.build_systems)
                        .await;
                // Boards are deliberately NOT reached here. Only one board tends
                // to be up (the one being developed), and the MCP client's
                // mailbox is serial, so dialing the others would queue-delay the
                // live one for as long as each dead board takes to time out.
                // Connecting is an explicit act — `device/connect` from the
                // Device group, or `ensure_device_connected` on the first
                // `device/test` / `device/deploy`.
                serialize_analysis(&analysis)
            }
            Err(e) => serde_json::json!({"error": e}),
        }
    }

    /// Initialize a project's own graph store and its per-project actors, then analyze the root.
    ///
    /// This is the half of `project/open` that *gives a directory its graph*: the store at
    /// `<root>/.spire/data`, the MCP config seeded into it, the query and sync actors pointed at the
    /// root, and the first analysis. What the two callers do next is what differs:
    ///
    /// - `project/open` makes the project the one in use — it connects the MCP servers
    ///   (`connect_mcp`) and starts the file watcher (`watch`), then records the shared root and
    ///   analysis.
    /// - `project/import` only repairs a directory that lost its graph — it seeds the store and
    ///   analyzes, leaves connecting and watching to the next open, and lets the store go again.
    async fn bootstrap_project(
        &self,
        deps: &CoordinatorFfiDeps,
        ffi_state: &FfiSharedState,
        root: &Path,
        connect_mcp: bool,
        watch: bool,
    ) -> Result<ProjectAnalysis, String> {
        // A SeleneDB store takes one exclusive writer lock, and the library graph may already hold
        // the library's own store (Foundation reads it before any project is open). Opening the
        // library itself as a project therefore releases that handle first; the lazy open in
        // `component_graph_for` brings it back the next time the library is browsed while some
        // other project is open.
        if Self::same_root(root, &crate::library::library_root()) {
            let library_graph = deps.library_graph_tx.clone();
            let (t, r) = tokio::sync::oneshot::channel();
            let _ = library_graph
                .send(MemoryGraphMessage::Release { reply_to: t })
                .await;
            if let Err(e) = r.await {
                tracing::warn!(
                    "[COORDINATOR] project/open: library graph release lost: {}",
                    e
                );
            }
        }
        let data_dir = root.join(".spire").join("data");
        if let Err(e) = std::fs::create_dir_all(&data_dir) {
            return Err(format!("Failed to create data dir: {}", e));
        }
        let (t, r) = tokio::sync::oneshot::channel();
        let _ = deps
            .memory_graph_tx
            .clone()
            .send(MemoryGraphMessage::Initialize {
                data_dir: data_dir.clone(),
                reply_to: t,
            })
            .await;
        if let Err(e) = r.await {
            return Err(format!("MemoryGraph init lost: {}", e));
        }
        let (t, r) = tokio::sync::oneshot::channel();
        let _ = deps
            .memory_graph_tx
            .clone()
            .send(MemoryGraphMessage::InitializeEmbedder {
                model_path: None,
                embedder: Some(Arc::new(spire_core::embedder::NoopEmbedder)
                    as Arc<dyn spire_core::models::embedding::Embedder>),
                reply_to: t,
            })
            .await;
        if let Err(e) = r.await {
            return Err(format!("Embedder init lost: {}", e));
        }

        // ── Bootstrap MCP config into the project graph ──
        // Prefer the project's own config/mcp-config.json; fall back to the
        // bundled global config so fresh/empty projects still get their
        // language MCP servers seeded into the graph.
        let mut config_path = root.join("config").join("mcp-config.json");
        if !config_path.exists() {
            let bundled = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .parent()
                .map(|p| p.join("config").join("mcp-config.json"))
                .unwrap_or_default();
            if bundled.exists() {
                config_path = bundled;
            }
        }
        if config_path.exists() {
            let (t, r) = tokio::sync::oneshot::channel();
            let _ = deps
                .memory_graph_tx
                .clone()
                .send(MemoryGraphMessage::BootstrapMcpConfig {
                    config_path: config_path.clone(),
                    reply_to: t,
                })
                .await;
            let _ = r.await;
        }
        if connect_mcp {
            let (t, r) = tokio::sync::oneshot::channel();
            let _ = deps
                .memory_graph_tx
                .clone()
                .send(MemoryGraphMessage::GetMcpConfig { reply_to: t })
                .await;
            if let Ok(Ok(servers)) = r.await {
                // Device servers are appended even when the project has no OTHER
                // MCP servers: a board is a per-project capability, not something
                // that follows from the graph already carrying MCP config. A guard
                // here used to skip this whole block for such projects, so their
                // boards were never registered and the UI had nothing to key the
                // Device group off.
                use spire_core::mcp::client::{McpServerConfig, TransportConfig};
                let configs: Vec<McpServerConfig> = servers
                    .into_iter()
                    .filter_map(|entry| {
                        let transport = if let Some(url) = entry.url {
                            TransportConfig::Http {
                                url,
                                headers: entry.headers.unwrap_or_default(),
                            }
                        } else {
                            let cmd = entry.command?;
                            TransportConfig::Stdio {
                                command: cmd,
                                args: entry.args,
                                env: entry.env.unwrap_or_default(),
                            }
                        };
                        Some(McpServerConfig {
                            name: entry.name,
                            transport,
                            autostart: entry.autostart,
                            build_type: None,
                        })
                    })
                    .collect();
                let configs = Self::with_device_mcp_configs(configs);

                if !configs.is_empty() {
                    let (t, _r) = tokio::sync::oneshot::channel();
                    let _ = self
                        .mcp_client_tx
                        .send(McpClientMessage::LoadConfigFromGraph {
                            servers: configs,
                            reply_to: t,
                        })
                        .await;
                    let (t, r) = tokio::sync::oneshot::channel();
                    let _ = self
                        .mcp_client_tx
                        .send(McpClientMessage::ConnectAll { reply_to: t })
                        .await;
                    // Wait for the servers to actually connect before
                    // continuing — avoids a race where plan generation
                    // starts before MCP tools are available.
                    let _ = r.await;
                }
            }
        }

        // ── Bootstrap per-project actors ──
        let (t, r) = tokio::sync::oneshot::channel();
        let _ = deps
            .project_query_tx
            .clone()
            .send(ProjectQueryMessage::Initialize {
                memory_graph_tx: deps.memory_graph_tx.clone(),
                project_root: root.to_path_buf(),
                reply_to: t,
            })
            .await;
        let _ = r.await;
        let (t, r) = tokio::sync::oneshot::channel();
        let _ = deps
            .project_sync_tx
            .clone()
            .send(ProjectSyncMessage::Bootstrap {
                project_root: root.to_path_buf(),
                reply_to: t,
            })
            .await;
        let _ = r.await;
        if watch {
            let _ = deps
                .tools_watcher_tx
                .clone()
                .send(FileWatcherMessage::StopWatching)
                .await;
            let (t, r) = tokio::sync::oneshot::channel();
            let _ = deps
                .tools_watcher_tx
                .clone()
                .send(FileWatcherMessage::StartWatching {
                    root: root.to_path_buf(),
                    output: ffi_state.watcher_out_tx.clone(),
                    reply_to: t,
                })
                .await;
            let _ = r.await;
        }
        let (t, r) = tokio::sync::oneshot::channel();
        let _ = deps
            .project_analyzer_tx
            .clone()
            .send(ProjectAnalyzerMessage::Analyze {
                project_root: root.to_path_buf(),
                reply_to: t,
            })
            .await;
        match r.await {
            Ok(Ok(a)) => Ok(a),
            Ok(Err(e)) => Err(format!("Analysis: {}", e)),
            Err(e) => Err(format!("Analysis lost: {}", e)),
        }
    }

    /// Release the project graph's store handle.
    ///
    /// A SeleneDB store has one exclusive writer lock on its WAL file, so the handle `project/open`
    /// took on `<root>/.spire/data` has to be let go before that directory can be removed (or claimed
    /// by a different root). Releasing an unopened graph is a no-op.
    async fn release_project_graph(deps: &CoordinatorFfiDeps) -> Result<(), String> {
        let (t, r) = tokio::sync::oneshot::channel();
        if deps
            .memory_graph_tx
            .send(MemoryGraphMessage::Release { reply_to: t })
            .await
            .is_err()
        {
            return Err("MemoryGraph release send failed".to_string());
        }
        match r.await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(e)) => Err(format!("MemoryGraph release: {}", e)),
            Err(e) => Err(format!("MemoryGraph release lost: {}", e)),
        }
    }

    /// `project/close` — let go of the open project's graph handle and shared state.
    ///
    /// `closeProject` in the UI only reset its own state; the Rust graph kept holding the store's
    /// exclusive writer lock until the next `project/open` re-`Initialize`d it. Clearing the shared
    /// root and analysis keeps later reads from answering against a project the UI has left.
    async fn handle_project_close(&self) -> serde_json::Value {
        let (deps, ffi_state) = match self.ffi_deps() {
            Ok(d) => d,
            Err(e) => return serde_json::json!({"error": e}),
        };
        let was_open = ffi_state
            .project_root
            .lock()
            .map(|root| root.is_some())
            .unwrap_or(false);
        if was_open {
            let _ = deps
                .tools_watcher_tx
                .send(FileWatcherMessage::StopWatching)
                .await;
            if let Err(e) = Self::release_project_graph(deps).await {
                return serde_json::json!({"error": e});
            }
        }
        *ffi_state.project_root.lock().unwrap() = None;
        *ffi_state.analysis.lock().unwrap() = None;
        serde_json::json!({"closed": true, "wasOpen": was_open})
    }

    /// `project/delete` — remove a project, graph and files together.
    ///
    /// Every project-owned record lives in the project's own store (`<root>/.spire/data`, beside its
    /// logs and snapshots under `<root>/.spire`), so the prune is the project directory: removing it
    /// takes the graph and the files in one step, rather than a walk of the name/scope-keyed
    /// decomposition nodes a node-level delete would have had to cover. The shared stores are left
    /// untouched: the user-level knowledge store (`~/.spire/knowledge`) and the component library's
    /// store (`<libraryRoot>/.spire/data`).
    ///
    /// If the target is the open project, its graph is released first, since the store cannot be
    /// unlinked while the graph holds its writer lock.
    async fn handle_project_delete(&self, params: &serde_json::Value) -> serde_json::Value {
        let (deps, ffi_state) = match self.ffi_deps() {
            Ok(d) => d,
            Err(e) => return serde_json::json!({"error": e}),
        };
        let root = match params
            .get("root")
            .and_then(|v| v.as_str())
            .map(PathBuf::from)
        {
            Some(r) if !r.as_os_str().is_empty() => r,
            _ => return serde_json::json!({"error": "Missing root"}),
        };
        // The same resolution `project/open` performs, so the directory removed is the one that was
        // opened: the recent list records the resolved root, and `project/open` reports it back.
        // Guards are checked against what the caller named *and* what it resolves to: a wrapper
        // aimed at a protected root must not be able to descend past the refusal.
        if let Err(e) = crate::subsystems::project::project_delete::delete_targets(&root) {
            return serde_json::json!({"error": e});
        }
        let root = resolve_project_root(&root);
        let targets = match crate::subsystems::project::project_delete::delete_targets(&root) {
            Ok(t) => t,
            Err(e) => return serde_json::json!({"error": e}),
        };

        // The open project's graph holds the exclusive WAL lock on its store, so it is let go before
        // the directory is unlinked — and the shared state cleared so no read answers against a store
        // that no longer exists. Releasing an unopened graph is a no-op.
        let open = ffi_state
            .project_root
            .lock()
            .ok()
            .and_then(|root| root.clone());
        if let Some(open) = open {
            if Self::same_root(&open, &root) {
                let _ = deps
                    .tools_watcher_tx
                    .send(FileWatcherMessage::StopWatching)
                    .await;
                if let Err(e) = Self::release_project_graph(deps).await {
                    return serde_json::json!({"error": e});
                }
                *ffi_state.project_root.lock().unwrap() = None;
                *ffi_state.analysis.lock().unwrap() = None;
            }
        }

        let mut removed: Vec<String> = Vec::new();
        for target in &targets {
            match std::fs::remove_dir_all(target) {
                Ok(()) => removed.push(target.to_string_lossy().to_string()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    return serde_json::json!({
                        "error": format!("Failed to remove {}: {}", target.display(), e),
                        "removed": removed,
                    })
                }
            }
        }
        serde_json::json!({
            "deleted": true,
            "root": root.to_string_lossy().to_string(),
            "removed": removed,
        })
    }

    /// `project/import` — give an existing project directory its graph back.
    ///
    /// The counterpart of the startup check for a directory that has its files but has lost
    /// `<root>/.spire`: the file tree *is* the project, so its graph can be rebuilt from it. An
    /// import runs the same store init and analysis `project/open` runs, without making the project
    /// the one in use — it does not set the shared root or analysis, does not watch the tree, and
    /// does not connect MCP servers. The store is let go before the reply, so the graph actor is not
    /// left holding a lock on a project the app has not opened.
    ///
    /// A missing directory is refused (there is nothing to import — that is the orphan record
    /// `project/delete` removes), and so is an import while another project is open, since the one
    /// graph actor can only hold one project's store.
    async fn handle_project_import(&self, params: &serde_json::Value) -> serde_json::Value {
        let (deps, ffi_state) = match self.ffi_deps() {
            Ok(d) => d,
            Err(e) => return serde_json::json!({"error": e}),
        };
        let root = match params
            .get("root")
            .and_then(|v| v.as_str())
            .map(PathBuf::from)
        {
            Some(r) if !r.as_os_str().is_empty() => r,
            _ => return serde_json::json!({"error": "Missing root"}),
        };
        let open = ffi_state
            .project_root
            .lock()
            .ok()
            .and_then(|root| root.clone());
        if open.is_some() {
            return serde_json::json!({
                "error": "Cannot import a project while another one is open"
            });
        }
        // The same two refusals `project/open` makes: scanning the home directory or the filesystem
        // root would hang for minutes.
        let root_canon = root.canonicalize().unwrap_or_else(|_| root.clone());
        let is_root_dir = root_canon.as_os_str() == std::ffi::OsStr::new("/");
        let is_home = std::env::var("HOME")
            .ok()
            .map(|h| {
                let hp = PathBuf::from(h);
                let hc = hp.canonicalize().unwrap_or(hp);
                root_canon == hc
            })
            .unwrap_or(false);
        if is_root_dir || is_home {
            return serde_json::json!({
                "error": "Please choose a project directory, not your home directory"
            });
        }
        // An import gives an existing file tree its graph; it does not create the tree. A path with
        // no directory behind it is the other check's orphan, not something to import.
        if !root.is_dir() {
            return serde_json::json!({"error": "No project directory to import"});
        }
        let root = resolve_project_root(&root);
        let analysis = match self
            .bootstrap_project(deps, ffi_state, &root, false, false)
            .await
        {
            Ok(a) => a,
            Err(e) => return serde_json::json!({"error": e}),
        };
        // The graph held the imported store only for the bootstrap; let it go so the next open does
        // not find a lock to displace, and the shared state still says nothing is open.
        if let Err(e) = Self::release_project_graph(deps).await {
            tracing::warn!("[COORDINATOR] project/import: graph release failed: {}", e);
        }
        serialize_analysis(&analysis)
    }

    /// `device/status` — every platform that declares a board, whether Spire is
    /// connected to it right now, and where artifacts deploy to.
    ///
    /// Tokens are never echoed back, only whether one is configured.
    async fn handle_device_status(&self) -> serde_json::Value {
        let online: Vec<String> = {
            let (tx, rx) = tokio::sync::oneshot::channel();
            if self
                .mcp_client_tx
                .send(McpClientMessage::GetServerDetails { reply_to: tx })
                .await
                .is_ok()
            {
                rx.await
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|detail| {
                        detail
                            .properties
                            .get("status")
                            .and_then(|status| status.as_str())
                            == Some("online")
                    })
                    .map(|detail| detail.name)
                    .collect()
            } else {
                Vec::new()
            }
        };

        let devices: Vec<serde_json::Value> = crate::platform::Platform::device_platforms()
            .iter()
            .filter_map(|platform| {
                let device = platform.device.as_ref()?;
                let mcp = device.mcp.as_ref();
                let name = platform.device_server_name()?;
                Some(serde_json::json!({
                    "platform": platform.id,
                    "platform_name": platform.name,
                    "server": name,
                    "url": mcp.map(|mcp| mcp.url.clone()),
                    "upload_endpoint": mcp
                        .and_then(|mcp| crate::device::upload_endpoint(&mcp.url).ok()),
                    "has_token": mcp
                        .and_then(|mcp| mcp.token.as_deref())
                        .map(|token| !token.trim().is_empty())
                        .unwrap_or(false),
                    "deploy_dest": device.deploy.as_ref().map(|deploy| deploy.dest.clone()),
                    "connected": online.iter().any(|online_name| online_name == &name),
                }))
            })
            .collect();

        serde_json::json!({ "devices": devices })
    }

    /// Resolve, connect and upload for a `device/*` request.
    ///
    /// The shared front half of `device/test` and `device/deploy`: both name a
    /// `platform` and a `path` to a cross-built binary, both ship that binary to
    /// the same upload endpoint, and only then do they differ in which tool they
    /// call on the board. Returning the staged facts as one object keeps the two
    /// handlers honest about sharing this — and on failure the returned object is
    /// the error to hand straight back to the caller.
    async fn stage_device_artifact(
        &self,
        params: &serde_json::Value,
    ) -> Result<serde_json::Value, serde_json::Value> {
        let platform_id = params
            .get("platform")
            .and_then(|value| value.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if platform_id.is_empty() {
            return Err(serde_json::json!({"error": "Missing platform"}));
        }

        let path_param = params
            .get("path")
            .and_then(|value| value.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if path_param.is_empty() {
            return Err(serde_json::json!({
                "error": "Missing path (the test binary to deploy, relative to the project root)"
            }));
        }

        let Some(platform) = crate::platform::Platform::from_registry(&platform_id) else {
            return Err(serde_json::json!({
                "error": format!("platform '{platform_id}' is not in the registry")
            }));
        };
        let Some(mcp) = platform
            .device
            .as_ref()
            .and_then(|device| device.mcp.as_ref())
        else {
            return Err(serde_json::json!({
                "error": format!("platform '{platform_id}' declares no device.mcp endpoint — see the platform registry entry for it")
            }));
        };

        // Resolve the binary against the project root when there is one, then
        // fall back to the path as given (an absolute path works either way).
        let root = self
            .ffi_deps()
            .ok()
            .and_then(|(_, state)| state.project_root.lock().unwrap().clone());

        // ── The optional cross-build (M3's missing leg) ──
        //
        // This used to be the caller's problem: `device/test` wanted a binary that already existed
        // ("build it for <platform> first"). With `build: true` the same call produces it, through
        // the *build tools*, so the artifact is the one this platform's module writes for this
        // triple — with its SDK environment and its flags — rather than whatever a hand-run command
        // happened to leave in the tree.
        if params
            .get("build")
            .and_then(|value| value.as_bool())
            .unwrap_or(false)
        {
            let Some(root) = root.as_ref() else {
                return Err(serde_json::json!({
                    "error": "build: true needs an open project (no project root is set)"
                }));
            };
            let root_str = root.to_string_lossy().to_string();

            // A build routes on a stored analysis, and asking for one is cheap — requiring the
            // caller to have analysed first would be the same hidden ordering requirement the fill
            // leg dropped, and it fails the same way (best-effort storage, so "I did analyse" is not
            // something the caller can rely on either).
            let analyzed = self
                .call_tool_json("build_analyze", serde_json::json!({ "path": root_str }))
                .await;
            if let Some(err) = analyzed.get("error").and_then(|value| value.as_str()) {
                return Err(serde_json::json!({
                    "error": format!("could not analyse {} before building: {err}", root.display())
                }));
            }

            let mut build_args = serde_json::json!({
                "path": root_str,
                "platform": platform_id,
                "mode": params.get("mode").and_then(|value| value.as_str()).unwrap_or("debug"),
            });
            if let Some(package) = params.get("package").and_then(|value| value.as_str()) {
                build_args["package"] = serde_json::json!(package);
            }
            let built = self.call_tool_json("build_build", build_args).await;
            if built.get("success").and_then(|value| value.as_bool()) != Some(true) {
                // The build's own output is the diagnosis: a cross-build fails for a reason the
                // user can act on (a missing target, a missing SDK), and paraphrasing it would
                // hide the one line that says which.
                let output = built
                    .get("output")
                    .and_then(|value| value.as_str())
                    .unwrap_or_default();
                let tail: Vec<&str> = output.lines().rev().take(25).collect();
                let tail = tail.into_iter().rev().collect::<Vec<_>>().join("\n");
                return Err(serde_json::json!({
                    "error": format!("cross-build for '{platform_id}' failed:\n{tail}")
                }));
            }
        }

        let candidate = match root.as_ref() {
            Some(root) => root.join(&path_param),
            None => PathBuf::from(&path_param),
        };
        let binary = if candidate.is_file() {
            candidate
        } else {
            PathBuf::from(&path_param)
        };
        if !binary.is_file() {
            return Err(serde_json::json!({
                "error": format!(
                    "test binary not found: {} — build it for {platform_id} first, or pass \
                     \"build\": true to have this call do it",
                    binary.display()
                )
            }));
        }

        let bytes = match std::fs::read(&binary) {
            Ok(bytes) => bytes,
            Err(err) => {
                return Err(
                    serde_json::json!({"error": format!("read {}: {err}", binary.display())}),
                )
            }
        };
        let name = params
            .get("name")
            .and_then(|value| value.as_str())
            .map(str::to_string)
            .filter(|name| !name.trim().is_empty())
            .or_else(|| {
                binary
                    .file_name()
                    .map(|name| name.to_string_lossy().to_string())
            })
            .unwrap_or_else(|| format!("{platform_id}-tests"));

        let server_name = format!("device-{platform_id}");
        if let Err(err) = self.ensure_device_connected(&server_name).await {
            return Err(serde_json::json!({ "error": err }));
        }

        let url = match crate::device::upload_url(&mcp.url, &name) {
            Ok(url) => url,
            Err(err) => return Err(serde_json::json!({ "error": err })),
        };
        if let Err(err) =
            crate::device::upload_binary(&url, mcp.token.as_deref(), &name, &bytes).await
        {
            return Err(serde_json::json!({ "error": err }));
        }

        Ok(serde_json::json!({
            "platform": platform_id,
            "server": server_name,
            "binary": binary.display().to_string(),
            "upload": { "url": url, "name": name, "bytes": bytes.len() },
            // Where this board wants production binaries installed, when the
            // registry says (`device.deploy.dest`) — `device/deploy` uses it.
            "deploy_dest": platform
                .device
                .as_ref()
                .and_then(|device| device.deploy.as_ref())
                .map(|deploy| deploy.dest.clone()),
        }))
    }

    /// `device/test` — deploy a cross-built test binary to a platform's board and
    /// run it there.
    ///
    /// The build itself stays with the build tools (`project/build`, the
    /// meson/cargo modules); this picks the artifact up, pushes it to the board's
    /// upload endpoint, calls the board's `run_test` tool and returns the board's
    /// result verbatim (exit code, streams, duration) so a caller — or the M4 fix
    /// loop — can act on it.
    async fn handle_device_test(&self, params: &serde_json::Value) -> serde_json::Value {
        let staged = match self.stage_device_artifact(params).await {
            Ok(staged) => staged,
            Err(err) => return err,
        };
        let server_name = staged["server"].as_str().unwrap_or_default().to_string();
        let name = staged["upload"]["name"]
            .as_str()
            .unwrap_or_default()
            .to_string();

        // Ask the board to run it.
        let mut arguments = serde_json::Map::new();
        arguments.insert("path".to_string(), serde_json::json!(name));
        if let Some(args) = params.get("args") {
            arguments.insert("args".to_string(), args.clone());
        }
        if let Some(timeout) = params.get("timeout_secs") {
            arguments.insert("timeout_secs".to_string(), timeout.clone());
        }

        let (tx, rx) = tokio::sync::oneshot::channel();
        if self
            .mcp_client_tx
            .send(McpClientMessage::CallTool {
                server_name: server_name.clone(),
                tool_name: "run_test".to_string(),
                arguments: Some(arguments),
                reply_to: tx,
            })
            .await
            .is_err()
        {
            return serde_json::json!({"error": "MCP client actor not available"});
        }

        match rx.await {
            Ok(Ok(result)) => {
                let output = result
                    .content
                    .iter()
                    .filter_map(|content| content.as_text_content().ok())
                    .map(|content| content.text.clone())
                    .collect::<Vec<_>>()
                    .join("\n");
                let passed = result.is_error != Some(true);
                serde_json::json!({
                    "platform": staged["platform"],
                    "server": server_name,
                    "binary": staged["binary"],
                    "upload": staged["upload"],
                    "passed": passed,
                    "result": result.structured_content,
                    "output": output,
                })
            }
            Ok(Err(err)) => {
                serde_json::json!({"error": format!("run_test on '{server_name}' failed: {err}")})
            }
            Err(_) => serde_json::json!({"error": "MCP client actor response error"}),
        }
    }

    /// The prompt the fix round sends: the board's own output, then the one instruction that keeps
    /// the model inside the project.
    ///
    /// Pure and separate so it can be tested without a board: what matters is that the *test's*
    /// words survive verbatim (a paraphrase loses the assertion, the file and the line — the three
    /// things a fix needs) and that the tail is bounded, because a failing harness can print
    /// thousands of lines and the model reads the end of a test run anyway.
    fn fix_prompt(output: &str, extra: Option<&str>) -> String {
        const KEPT_LINES: usize = 60;
        let lines: Vec<&str> = output.lines().collect();
        let start = lines.len().saturating_sub(KEPT_LINES);
        let mut kept = lines[start..].join("\n");
        if start > 0 {
            kept = format!("… ({start} earlier lines omitted)\n{kept}");
        }
        let context = extra
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(|text| format!("\n\nWhat this project is: {text}"))
            .unwrap_or_default();
        format!(
            "The tests for this project failed on the target board. The board said:\n\n{kept}\n\n\
             Fix the cause in this project's source — do not weaken or delete the test, and do not \
             touch the board's own tooling. Keep the change as small as the failure allows.{context}"
        )
    }

    /// Refuse to run an editing loop in a tree that cannot be rolled back, naming the way to get one.
    async fn require_git_repo(root: &Path) -> Result<(), String> {
        let out = tokio::process::Command::new("git")
            .current_dir(root)
            .args(["rev-parse", "--git-dir"])
            .output()
            .await;
        match out {
            Ok(out) if out.status.success() => Ok(()),
            Ok(_) => Err(format!(
                "{} is not a git repository, so a fix could not be rolled back — run `git init` \
                 there first (the wizard's scaffolds do this for you)",
                root.display()
            )),
            Err(e) => Err(format!("could not ask git about {}: {e}", root.display())),
        }
    }

    /// The files an editing loop touched, as git sees them: `(modified, created)`.
    ///
    /// `git status --porcelain` rather than `git diff`, because a fix can *create* a file — and
    /// `git diff` does not mention untracked files at all, so a loop that added one would report
    /// "no file changed, so there is nothing to revert" about a project it had just written to. (A
    /// test with an untracked file is what caught that.) The two lists are separate because they are
    /// undone differently: `git checkout --` for a modified file, deletion for a new one.
    ///
    /// A git failure here is not an error for the caller: it means both lists are empty.
    async fn git_changed_files(root: &Path) -> (Vec<String>, Vec<String>) {
        let Ok(out) = tokio::process::Command::new("git")
            .current_dir(root)
            .args(["status", "--porcelain"])
            .output()
            .await
        else {
            return (Vec::new(), Vec::new());
        };
        let mut modified = Vec::new();
        let mut created = Vec::new();
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            if line.len() < 4 {
                continue;
            }
            let (status, path) = line.split_at(2);
            let path = path.trim();
            if path.is_empty() {
                continue;
            }
            // A rename reads `R  old -> new`; the file that exists now is what a user would revert.
            let path = path.rsplit(" -> ").next().unwrap_or(path).to_string();
            if status.trim() == "??" {
                created.push(path);
            } else {
                modified.push(path);
            }
        }
        (modified, created)
    }

    /// Trap control, passed through to the board: `run` / `start` / `stop` / `status` / `logs` (M5).
    ///
    /// The **board owns the process table** — it is the machine running the binaries — so this is
    /// deliberately thin: resolve the platform's `device.mcp`, make sure the server is connected, call
    /// the tool with everything except `platform` (which names the board here, not the process) and
    /// return the board's answer. Mirroring the board's state in the host would give two answers to
    /// "what is running", and the stale one would be the one shown.
    ///
    /// A tool-level failure comes back as `error` (from the board's `isError`) so the UI reads one
    /// structure, and the board's own words survive — they name the pid, the signal and the log path.
    async fn handle_device_tool(
        &self,
        tool: &str,
        params: &serde_json::Value,
    ) -> serde_json::Value {
        let platform_id = params
            .get("platform")
            .and_then(|value| value.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if platform_id.is_empty() {
            return serde_json::json!({ "error": format!("device/{tool}: 'platform' is required") });
        }
        let Some(platform) = crate::platform::Platform::from_registry(&platform_id) else {
            return serde_json::json!({
                "error": format!("platform '{platform_id}' is not in the registry")
            });
        };
        if platform
            .device
            .as_ref()
            .and_then(|device| device.mcp.as_ref())
            .is_none()
        {
            return serde_json::json!({
                "error": format!("platform '{platform_id}' declares no device.mcp endpoint — see the platform registry entry for it")
            });
        }
        let server_name = format!("device-{platform_id}");
        if let Err(err) = self.ensure_device_connected(&server_name).await {
            return serde_json::json!({ "error": err });
        }

        let mut arguments = params.as_object().cloned().unwrap_or_default();
        arguments.remove("platform");
        let (tx, rx) = tokio::sync::oneshot::channel();
        if self
            .mcp_client_tx
            .send(McpClientMessage::CallTool {
                server_name: server_name.clone(),
                tool_name: tool.to_string(),
                arguments: Some(arguments),
                reply_to: tx,
            })
            .await
            .is_err()
        {
            return serde_json::json!({ "error": "MCP client actor not available" });
        }

        match rx.await {
            Ok(Ok(result)) => {
                let output = result
                    .content
                    .iter()
                    .filter_map(|content| content.as_text_content().ok())
                    .map(|content| content.text.clone())
                    .collect::<Vec<_>>()
                    .join("\n");
                if result.is_error == Some(true) {
                    return serde_json::json!({ "error": output, "platform": platform_id });
                }
                serde_json::json!({
                    "platform": platform_id,
                    "server": server_name,
                    "tool": tool,
                    "result": result.structured_content,
                    "output": output,
                })
            }
            Ok(Err(err)) => serde_json::json!({
                "error": format!("{tool} on '{server_name}' failed: {err}")
            }),
            Err(_) => serde_json::json!({ "error": "MCP client actor response error" }),
        }
    }

    /// `device/fix_test` — M4: run the tests on the board, and on failure hand the output to the
    /// code-modification path, rebuild and run again — **bounded**, and only where the result is
    /// revertible.
    ///
    /// Two disciplines make this safe to automate rather than a loop that quietly rewrites a project:
    ///
    /// - **Revertible**: the project must be a git repository. The wizard's scaffolds make every
    ///   project one, with a committed baseline, precisely so LLM changes can be reviewed as a diff —
    ///   so the loop refuses with that reason rather than editing a tree nobody can undo. It reports
    ///   the files it changed and the command that reverts them, and does **not** revert them itself:
    ///   discarding a user's changes automatically is a bigger act than the one they asked for.
    /// - **Bounded**: `max_rounds` (default 2, capped at 4) counts *fixes*, not runs. A run that
    ///   passes ends the loop; a fix that is refused ends it with the reason, because a model that
    ///   cannot produce a change on one round cannot on the next either.
    async fn handle_device_fix_test(&self, params: &serde_json::Value) -> serde_json::Value {
        let max_rounds = params
            .get("max_rounds")
            .and_then(|value| value.as_u64())
            .unwrap_or(2)
            .clamp(1, 4) as u32;

        let root = match self
            .ffi_deps()
            .ok()
            .and_then(|(_, state)| state.project_root.lock().unwrap().clone())
        {
            Some(root) => root,
            None => {
                return serde_json::json!({
                    "error": "device/fix_test needs an open project (the loop edits its source)"
                })
            }
        };
        if let Err(reason) = Self::require_git_repo(&root).await {
            return serde_json::json!({ "error": reason });
        }

        // The loop owns the build: it is defined as "build, run, and fix what fails", so the caller
        // does not get to switch that off and have it report a missing binary instead.
        let mut test_args = params.clone();
        if let Some(obj) = test_args.as_object_mut() {
            obj.insert("build".to_string(), serde_json::json!(true));
            obj.remove("max_rounds");
        }

        let mut rounds: u32 = 0;
        let mut last_run = serde_json::json!(null);
        let mut fix_refused: Option<String> = None;

        for attempt in 0..=max_rounds {
            let run = self.call_tool_json("device/test", test_args.clone()).await;
            if let Some(err) = run.get("error").and_then(|value| value.as_str()) {
                // A run that could not happen — no board, a failed build — is not something a fix
                // round can help with, so it is reported rather than turned into a fix prompt.
                return serde_json::json!({
                    "passed": false,
                    "rounds": rounds,
                    "error": err,
                    "run": last_run,
                });
            }
            if run.get("passed").and_then(|value| value.as_bool()) == Some(true) {
                return serde_json::json!({ "passed": true, "rounds": rounds, "run": run });
            }
            last_run = run;
            if attempt == max_rounds {
                break;
            }

            let output = last_run
                .get("output")
                .and_then(|value| value.as_str())
                .unwrap_or_default();
            let mut fix_args = serde_json::json!({
                "path": root.to_string_lossy(),
                "prompt": Self::fix_prompt(output, params.get("prompt").and_then(|v| v.as_str())),
            });
            if let Some(platform) = params.get("platform").and_then(|value| value.as_str()) {
                fix_args["platform"] = serde_json::json!(platform);
            }
            let fix = self.call_tool_json("modify/code", fix_args).await;
            match fix.get("success").and_then(|value| value.as_bool()) {
                Some(true) => rounds += 1,
                _ => {
                    fix_refused = Some(
                        fix.get("error")
                            .and_then(|value| value.as_str())
                            .unwrap_or("the fix round did not change anything")
                            .to_string(),
                    );
                    break;
                }
            }
        }

        let (modified, created) = Self::git_changed_files(&root).await;
        // The note names both commands, because the two cases are undone differently — and it does
        // not run them: discarding a user's changes automatically is a bigger act than the one they
        // asked for.
        let mut reverts: Vec<String> = Vec::new();
        if !modified.is_empty() {
            reverts.push(format!("git checkout -- {}", modified.join(" ")));
        }
        if !created.is_empty() {
            reverts.push(format!("rm {}", created.join(" ")));
        }
        let mut result = serde_json::json!({
            "passed": false,
            "rounds": rounds,
            "run": last_run,
            "changed": modified,
            "added": created,
            "note": if reverts.is_empty() {
                "no file changed, so there is nothing to revert".to_string()
            } else {
                format!("revert with: {}", reverts.join("; "))
            },
        });
        if let Some(reason) = fix_refused {
            result["fix_refused"] = serde_json::json!(reason);
        }
        result
    }

    /// `device/deploy` — install a cross-built production binary on a board.
    ///
    /// The same front half as `device/test` (resolve → connect → upload), then
    /// the board's `deploy` tool instead of `run_test`: the artifact is copied
    /// to a destination the board keeps, replacing any previous copy. That is
    /// what makes this "deploy" rather than "test" — `run_test` runs an artifact
    /// out of the scratch work directory and reports.
    ///
    /// The destination comes from the request (`dest`), else from the platform's
    /// `device.deploy.dest` in the registry — which is what gives that field a
    /// purpose. Starting and supervising what was deployed is trap control (M5).
    async fn handle_device_deploy(&self, params: &serde_json::Value) -> serde_json::Value {
        let staged = match self.stage_device_artifact(params).await {
            Ok(staged) => staged,
            Err(err) => return err,
        };

        let dest = params
            .get("dest")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|dest| !dest.is_empty())
            .map(str::to_string)
            .or_else(|| {
                staged["deploy_dest"]
                    .as_str()
                    .map(str::trim)
                    .filter(|dest| !dest.is_empty())
                    .map(str::to_string)
            });
        let Some(dest) = dest else {
            return serde_json::json!({
                "error": format!(
                    "no deploy destination: pass \"dest\", or set device.deploy.dest for platform '{}' in the platform registry",
                    staged["platform"].as_str().unwrap_or_default()
                )
            });
        };

        let server_name = staged["server"].as_str().unwrap_or_default().to_string();
        let mut arguments = serde_json::Map::new();
        arguments.insert(
            "path".to_string(),
            serde_json::json!(staged["upload"]["name"].as_str().unwrap_or_default()),
        );
        arguments.insert("dest".to_string(), serde_json::json!(dest));
        if let Some(install_as) = params.get("install_as") {
            arguments.insert("name".to_string(), install_as.clone());
        }

        let (tx, rx) = tokio::sync::oneshot::channel();
        if self
            .mcp_client_tx
            .send(McpClientMessage::CallTool {
                server_name: server_name.clone(),
                tool_name: "deploy".to_string(),
                arguments: Some(arguments),
                reply_to: tx,
            })
            .await
            .is_err()
        {
            return serde_json::json!({"error": "MCP client actor not available"});
        }

        match rx.await {
            Ok(Ok(result)) => {
                let output = result
                    .content
                    .iter()
                    .filter_map(|content| content.as_text_content().ok())
                    .map(|content| content.text.clone())
                    .collect::<Vec<_>>()
                    .join("\n");
                serde_json::json!({
                    "platform": staged["platform"],
                    "server": server_name,
                    "binary": staged["binary"],
                    "upload": staged["upload"],
                    "dest": dest,
                    "deployed": result.is_error != Some(true),
                    "result": result.structured_content,
                    "output": output,
                })
            }
            Ok(Err(err)) => {
                serde_json::json!({"error": format!("deploy on '{server_name}' failed: {err}")})
            }
            Err(_) => serde_json::json!({"error": "MCP client actor response error"}),
        }
    }

    /// MCP configs for every platform that declares a device endpoint.
    ///
    /// Registering is cheap and side-effect free: these configs carry
    /// `autostart: false`, so the MCP client's `ConnectAll` skips them and a
    /// powered-off board can never delay startup. Reaching a board is a
    /// deliberate act — `device/connect`, or the first `device/test`.
    fn device_mcp_configs() -> Vec<spire_core::mcp::client::McpServerConfig> {
        crate::platform::Platform::device_platforms()
            .iter()
            .filter_map(|platform| platform.device_mcp_config())
            .collect()
    }

    /// Append the device MCP servers to a config set loaded from the graph.
    ///
    /// `LoadConfigFromGraph` replaces the client's entire config set, so every
    /// path that reloads from the graph has to re-add the device servers —
    /// otherwise the boards silently vanish from the server list.
    fn with_device_mcp_configs(
        mut configs: Vec<spire_core::mcp::client::McpServerConfig>,
    ) -> Vec<spire_core::mcp::client::McpServerConfig> {
        for config in Self::device_mcp_configs() {
            if !configs.iter().any(|existing| existing.name == config.name) {
                configs.push(config);
            }
        }
        configs
    }

    // NOTE: there was a `connect_devices_in_background` here, dialing every
    // board a project builds for on project open. It was removed once connecting
    // became an explicit UI action: with one target under development at a time,
    // the other boards are predictably absent, and the MCP client's serial
    // mailbox meant those timeouts delayed the live board's first request. Use
    // `device/connect` (the Device group's button) or `device/test`, which
    // connects on demand through `ensure_device_connected`.

    /// Make sure a device server is connected before talking to it.
    ///
    /// Connecting is explicit now (`device/connect` from the Device group), so a
    /// board may well be offline here — or the MCP client reloaded its config and
    /// dropped it — hence the check-and-connect on demand.
    async fn ensure_device_connected(&self, server_name: &str) -> Result<(), String> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        if self
            .mcp_client_tx
            .send(McpClientMessage::GetServerDetails { reply_to: tx })
            .await
            .is_err()
        {
            return Err("MCP client actor not available".to_string());
        }

        let online = rx.await.unwrap_or_default().into_iter().any(|detail| {
            detail.name == server_name
                && detail
                    .properties
                    .get("status")
                    .and_then(|status| status.as_str())
                    == Some("online")
        });
        if online {
            return Ok(());
        }

        let (tx, rx) = tokio::sync::oneshot::channel();
        if self
            .mcp_client_tx
            .send(McpClientMessage::Connect {
                server_name: server_name.to_string(),
                reply_to: tx,
            })
            .await
            .is_err()
        {
            return Err("MCP client actor not available".to_string());
        }

        match rx.await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(err)) => Err(format!("board '{server_name}' is not reachable: {err}")),
            Err(_) => Err("MCP client actor response error".to_string()),
        }
    }

    /// Re-run a fresh project analysis (always a disk scan, never cached).
    async fn handle_analyze_project(&self, params: &serde_json::Value) -> serde_json::Value {
        let (deps, ffi_state) = match self.ffi_deps() {
            Ok(d) => d,
            Err(e) => return serde_json::json!({"error": e}),
        };

        let custom_root = params
            .get("root")
            .and_then(|v| v.as_str())
            .map(PathBuf::from);
        if let Some(root) = custom_root {
            // Resolve wrapper folders (same auto-descend as project/open) so a
            // refresh/analyze on the OUTER path never re-points the project root.
            let resolved = resolve_project_root(&root);
            let analysis: Option<ProjectAnalysis> = async {
                let (t, r) = tokio::sync::oneshot::channel();
                let _ = deps
                    .project_analyzer_tx
                    .clone()
                    .send(ProjectAnalyzerMessage::Analyze {
                        project_root: resolved.clone(),
                        reply_to: t,
                    })
                    .await;
                r.await.ok().and_then(|r| r.ok())
            }
            .await;
            match analysis {
                Some(a) => {
                    // Keep the shared project root in sync so subsequent relative
                    // file reads resolve against the REAL project root.
                    *ffi_state.project_root.lock().unwrap() = Some(resolved.clone());
                    // Re-point ProjectBuildActor (it resolves relative build paths).
                    let _ = deps
                        .project_build_tx
                        .clone()
                        .send(ProjectBuildMessage::SetProjectRoot {
                            root: resolved.clone(),
                        })
                        .await;
                    return serialize_analysis(&a);
                }
                None => {
                    return serde_json::json!({
                        "error": format!("Failed to analyze project at {}", resolved.display())
                    });
                }
            }
        }

        // Return real analysis if available, otherwise an actionable error.
        if let Some(ref analysis) = *ffi_state.analysis.lock().unwrap() {
            return serialize_analysis(analysis);
        }
        serde_json::json!({
            "error": "No project opened; call project/open with a root directory"
        })
    }

    /// Fetch the last persisted build status for a directory (+ optional target)
    /// from the graph config key `build.last.<path>[.<target>]`.
    async fn handle_project_build_status(&self, params: &serde_json::Value) -> serde_json::Value {
        let (deps, _ffi_state) = match self.ffi_deps() {
            Ok(d) => d,
            Err(e) => return serde_json::json!({"error": e}),
        };

        let status_path = params
            .get("path")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let status_target = params
            .get("target")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        // `kind` selects which action's status to read: build (default) / lint /
        // test / clean — each is stored under `<kind>.last.<path>[.<target>]`.
        let status_kind = params
            .get("kind")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| "build".to_string());
        let key = if status_target.trim().is_empty() {
            format!("{}.last.{}", status_kind, status_path)
        } else {
            format!("{}.last.{}.{}", status_kind, status_path, status_target)
        };

        let (t, r) = tokio::sync::oneshot::channel();
        let _ = deps
            .memory_graph_tx
            .clone()
            .send(MemoryGraphMessage::GetConfig { key, reply_to: t })
            .await;
        match r.await {
            Ok(Ok(Some(value))) => value,
            _ => serde_json::Value::Null,
        }
    }

    /// Query the knowledge graph for Diagnostic nodes and return them as a JSON
    /// array, optionally filtered by subproject directory path.
    async fn handle_project_diagnostics(&self, params: &serde_json::Value) -> serde_json::Value {
        let (deps, _ffi_state) = match self.ffi_deps() {
            Ok(d) => d,
            Err(e) => return serde_json::json!({"error": e}),
        };

        let filter_path = params
            .get("path")
            .and_then(|v| v.as_str())
            .map(|s| s.trim_end_matches('/').to_string())
            .unwrap_or_default();

        let (t, r) = tokio::sync::oneshot::channel();
        let _ = deps
            .memory_graph_tx
            .clone()
            .send(MemoryGraphMessage::QueryAttrNodes {
                node_type: Some("Diagnostic".to_string()),
                subtype: None,
                name: None,
                limit: Some(2000),
                reply_to: t,
            })
            .await;
        let result: Vec<serde_json::Value> = match r.await {
            Ok(Ok(nodes)) => {
                let mut filtered: Vec<serde_json::Value> = Vec::new();
                let mut all_build: Vec<serde_json::Value> = Vec::new();
                for node in nodes {
                    let message = node
                        .get("message")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let file = node
                        .get("file")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());
                    let line = node.get("line").and_then(|v| v.as_u64()).map(|n| n as u32);
                    let column = node
                        .get("column")
                        .and_then(|v| v.as_u64())
                        .map(|n| n as u32);
                    let severity = node
                        .get("severity")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let build_type = node
                        .get("build_type")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let build_run_id = node
                        .get("build_run_id")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());
                    if severity != "warning" && severity != "error" {
                        continue;
                    }
                    if message.trim().is_empty() {
                        continue;
                    }
                    let f = file.clone().unwrap_or_default();
                    let entry = serde_json::json!({
                        "severity": severity,
                        "file": file,
                        "line": line,
                        "column": column,
                        "message": message,
                        "buildType": build_type,
                        "buildRunId": build_run_id,
                    });
                    if build_type == "build" {
                        all_build.push(entry);
                        continue;
                    }
                    if filter_path.is_empty() || f.is_empty() || f.starts_with(&filter_path) {
                        filtered.push(entry);
                    }
                }
                if filtered.is_empty() && !all_build.is_empty() && !filter_path.is_empty() {
                    // Subproject has no diagnostics of its own yet — show the
                    // shared build's warnings so the pane isn't misleading.
                    filtered = all_build;
                }
                filtered
            }
            _ => Vec::new(),
        };
        serde_json::to_value(result).unwrap_or(serde_json::Value::Null)
    }

    /// Answer `project/getBuildTarget` (bare method or the `tools/call`
    /// envelope from Swift) directly from the in-memory analysis — the
    /// authoritative BuildManager result — so target-scoped data is always
    /// available the moment analysis completes.
    async fn handle_project_get_build_target(
        &self,
        method: &str,
        params: &serde_json::Value,
    ) -> serde_json::Value {
        let (_deps, ffi_state) = match self.ffi_deps() {
            Ok(d) => d,
            Err(e) => return serde_json::json!({"error": e}),
        };

        let (target_name, _is_envelope) = if method == "tools/call" {
            let name = params
                .get("args")
                .and_then(|a| a.get("name"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            (name, true)
        } else {
            let name = params
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            (name, false)
        };

        let Some(analysis) = ffi_state.analysis.lock().unwrap().as_ref().cloned() else {
            return serde_json::json!({"error": "No project analyzed yet"});
        };

        // Find the BuildMetadata whose targets contain the requested name.
        let Some(meta) = analysis
            .build_systems
            .iter()
            .find(|bs| bs.targets.iter().any(|t| t.name == target_name))
        else {
            return serde_json::json!({
                "error": format!("Build target not found: {}", target_name)
            });
        };

        // Use the analyzer's parsed source files for this target (the exact set
        // compiled for it) instead of guessing directories.
        let target = meta.targets.iter().find(|t| t.name == target_name);
        let declared_sources: Vec<String> =
            target.map(|t| t.source_files.to_vec()).unwrap_or_default();

        let mut files: Vec<serde_json::Value> = Vec::new();
        if !declared_sources.is_empty() {
            let scope_dir = target_name
                .strip_prefix("ai-trap-")
                .map(|s| s.to_string())
                .unwrap_or_default();
            for s in &declared_sources {
                let path = if s.starts_with("src/") || s.starts_with("include/") {
                    format!("toolkit/{s}")
                } else if !scope_dir.is_empty() {
                    format!("{scope_dir}/{s}")
                } else {
                    s.clone()
                };
                files.push(serde_json::json!({
                    "path": path,
                    "role": "source",
                    "language": "C++",
                }));
            }
        } else {
            // Fallback when source_files weren't parsed — scope to the platform dir.
            let scope_dir = target_name
                .strip_prefix("ai-trap-")
                .map(|s| s.to_string())
                .unwrap_or_default();
            if scope_dir.is_empty() {
                crate::ffi::collect_tree_files(&analysis.file_tree, &mut files);
            } else if let Some(dir_node) =
                crate::ffi::find_tree_dir(&analysis.file_tree, &scope_dir)
            {
                crate::ffi::collect_tree_files(dir_node, &mut files);
            }
        }

        // Dependencies are STRICTLY per-target — the selected target's own list,
        // parsed from its meson.build section. There is deliberately NO fallback
        // to the flat metadata-level list: that list is the union of every
        // platform's `dependency()` calls, so falling back made one platform's
        // pane show all platforms' libraries.
        let deps: Vec<serde_json::Value> = target
            .map(|t| t.dependencies.as_slice())
            .unwrap_or(&[])
            .iter()
            .map(|d| {
                serde_json::json!({
                    "name": d.name,
                    "version": d.version_req,
                })
            })
            .collect();

        serde_json::json!({
            "name": target_name,
            "kind": meta.targets.iter().find(|t| t.name == target_name)
                .and_then(|t| t.kind.first()).cloned().unwrap_or_default(),
            "configFile": meta.config_files.first().cloned().unwrap_or_default(),
            // The SELECTED target's own platform — not every platform in the
            // project (which is what made the pane list all of them).
            "platform": target.map(|t| vec![t.platform.clone()]).unwrap_or_default(),
            "dependencies": deps,
            "files": files,
        })
    }

    /// `createProject/Plan` — single-round-trip describe-the-project flow:
    /// compute the in-memory structural contract (no disk writes) + LLM plan,
    /// returning both `{plan, spec}` for UI approval.
    /// Read the wizard's `structure`/`embedded` params (shared by all
    /// createProject/* handlers). `structure` defaults to None (→ Native).
    fn params_structure_embedded(
        params: &serde_json::Value,
    ) -> (Option<spire_core::build_types::ProjectStructure>, bool) {
        let structure = params
            .get("structure")
            .and_then(|v| v.as_str())
            .map(spire_core::build_types::ProjectStructure::from_str);
        let embedded = params
            .get("embedded")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        (structure, embedded)
    }

    /// The **decomposition** a creation request carries, when it carries one.
    ///
    /// Parsed and **checked** before anything is created — the same six rules a composition is held
    /// to — so a spec that was edited by hand (or by a later UI) is held to them too. A project
    /// scaffolded from a decomposition that does not hold together is a project whose stated design is
    /// wrong, and its `SPIRE.application.json` would be the lie; the refusal lists the problems
    /// instead.
    fn params_application(
        params: &serde_json::Value,
    ) -> Result<Option<crate::build::application_spec::ApplicationSpec>, String> {
        let Some(value) = params.get("application").filter(|value| !value.is_null()) else {
            return Ok(None);
        };
        let spec: crate::build::application_spec::ApplicationSpec =
            serde_json::from_value(value.clone())
                .map_err(|e| format!("`application` is not an application spec: {e}"))?;
        crate::build::application_spec::validate(&spec).map_err(|problems| {
            format!(
                "`application` is not a decomposition that holds together:\n  - {}",
                problems.join("\n  - ")
            )
        })?;
        Ok(Some(spec))
    }

    /// **What this tree's decision is filed under** — the key the record is looked up by.
    ///
    /// `projectName` when the caller states it, and otherwise the name of the root being checked,
    /// *descended through a wrapper* the way every other root resolution here does
    /// ([`resolve_project_root`]).
    ///
    /// The caller's field comes first because it is the authoritative one, and a caller that scaffolded
    /// this tree **should hand its own name back**: `store_accepted_design` keys the record by the
    /// `projectName` the scaffold request stated — that field travels to the store untouched
    /// (`ProjectCreationMessage::ScaffoldProject { project_name }`) — and the tree's directory is **not**
    /// always that name. A sheet with a *fixed location* keeps the root it was handed while the name beside
    /// it stays editable (`CreateProjectSheet.fixedLocation` seeds the field from the folder and then the
    /// `locationField` is hidden, so the two can differ), which makes a tree that does not carry the name
    /// its own decision was filed under reachable rather than theoretical. The root's name is the *fallback*
    /// for a caller that states none — the wizard's default flow, where the root is `<location>/<name>` —
    /// and not a rule the tree states: a project scaffolded under one name and verified without it reads
    /// `absent` here, which is exactly why the field exists instead of being derived.
    ///
    /// `None` only when there is no name either way (no field, and a root that names no directory of its
    /// own: `"."`, `"/"`), and the caller then answers that it could not ask rather than guessing. A
    /// decision *could* sit under a name this reader cannot derive — a scaffold with no `projectName`
    /// files its record under the empty one (`mem_name("", …)`, i.e. `::spire.design_record`), and the legs
    /// that plan a tree invent one for themselves (`my_project` / `spire-app`) — so a reader that picked
    /// one of those would be asserting a key, not looking up a project.
    fn params_project_name(params: &serde_json::Value, root: &std::path::Path) -> Option<String> {
        let named = params
            .get("projectName")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|name| !name.is_empty());
        match named {
            Some(name) => Some(name.to_string()),
            None => resolve_project_root(root)
                .file_name()
                .map(|name| name.to_string_lossy().into_owned()),
        }
    }

    /// `designSource` — **the door a reviewed design came through**, when the caller says it:
    /// `composition_file`, and — for a graph written while the design form existed — `answers` or
    /// `model` (see [`DesignSource`]).
    ///
    /// Optional, and an unknown name is refused rather than ignored. What this field is for is the one
    /// thing about a design that does not survive into the spec — *who decided it* — and the scaffold
    /// records it as the decision behind the composition it writes. A typo dropped silently would
    /// therefore record no decision at all while looking exactly like a run that had.
    fn params_design_source(params: &serde_json::Value) -> Result<Option<DesignSource>, String> {
        match params
            .get("designSource")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|name| !name.is_empty())
        {
            None => Ok(None),
            Some(name) => DesignSource::from_name(name)
                .map(Some)
                .map_err(|e| format!("`designSource`: {e}")),
        }
    }

    async fn handle_create_project_plan(&self, params: &serde_json::Value) -> serde_json::Value {
        let (deps, _ffi_state) = match self.ffi_deps() {
            Ok(d) => d,
            Err(e) => return serde_json::json!({"error": e}),
        };

        let goal = params
            .get("goal")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let root_dir = params
            .get("rootDir")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let project_name = params
            .get("projectName")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let language = params
            .get("language")
            .and_then(|v| v.as_str())
            .unwrap_or("Rust")
            .to_string();
        let platforms: Vec<String> = params
            .get("platforms")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|p| p.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();

        let (structure, embedded) = Self::params_structure_embedded(params);
        let application = match Self::params_application(params) {
            Ok(application) => application,
            Err(e) => return serde_json::json!({ "error": e }),
        };
        // Where the container an application depends on lives, when the wizard's picker
        // supplied one. Absent for every other structure — and an application without it is refused
        // downstream by name, rather than scaffolded against nothing.
        let embedded_root = params
            .get("embeddedRoot")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let result: Result<_, String> = async {
            let (t, r) = tokio::sync::oneshot::channel();
            let _ = deps
                .project_creation_tx
                .clone()
                .send(ProjectCreationMessage::PlanScaffold {
                    goal,
                    root_dir: PathBuf::from(root_dir),
                    project_name,
                    language,
                    platforms,
                    structure,
                    embedded_root,
                    embedded,
                    application,
                    reply_to: t,
                })
                .await;
            r.await.map_err(|e| format!("lost: {}", e))
        }
        .await;
        match result {
            Ok(Ok(res)) => serde_json::json!({
                "plan": res.plan,
                "spec": res.spec,
            }),
            Ok(Err(e)) => serde_json::json!({"error": e.to_string()}),
            Err(e) => serde_json::json!({"error": e}),
        }
    }

    /// `createProject/GeneratePlan` — LLM-decomposed plan for a new project.
    async fn handle_create_project_generate_plan(
        &self,
        params: &serde_json::Value,
    ) -> serde_json::Value {
        let (deps, _ffi_state) = match self.ffi_deps() {
            Ok(d) => d,
            Err(e) => return serde_json::json!({"error": e}),
        };

        let goal = params
            .get("goal")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let root_dir = params
            .get("rootDir")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let language = params
            .get("language")
            .and_then(|v| v.as_str())
            .unwrap_or("Rust")
            .to_string();
        let platforms: Vec<String> = params
            .get("platforms")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|p| p.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();

        let (structure, embedded) = Self::params_structure_embedded(params);
        // The library an ESP-IDF application is built against. The plan needs it for the same reason
        // the scaffold does: the library's `SPIRE.md` is read into the prompt, so a plan asked for
        // without it is a plan written against an architecture the model was never shown.
        let embedded_root = params
            .get("embeddedRoot")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);

        let result: Result<_, String> = async {
            let (t, r) = tokio::sync::oneshot::channel();
            let _ = deps
                .project_creation_tx
                .clone()
                .send(ProjectCreationMessage::GeneratePlan {
                    goal,
                    root_dir: PathBuf::from(root_dir),
                    language,
                    platforms,
                    structure,
                    embedded_root,
                    embedded,
                    reply_to: t,
                })
                .await;
            r.await.map_err(|e| format!("lost: {}", e))
        }
        .await;
        match result {
            Ok(Ok(plan)) => {
                serde_json::to_value(plan).unwrap_or(serde_json::json!({"error": "serialize"}))
            }
            Ok(Err(e)) => serde_json::json!({"error": e.to_string()}),
            Err(e) => serde_json::json!({"error": e}),
        }
    }

    /// `createProject/Scaffold` — materialize the structural scaffold offline.
    async fn handle_create_project_scaffold(
        &self,
        params: &serde_json::Value,
    ) -> serde_json::Value {
        let (deps, _ffi_state) = match self.ffi_deps() {
            Ok(d) => d,
            Err(e) => return serde_json::json!({"error": e}),
        };

        let project_name = params
            .get("projectName")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let root_dir = params
            .get("rootDir")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let language = params
            .get("language")
            .and_then(|v| v.as_str())
            .unwrap_or("Rust")
            .to_string();
        let platforms: Vec<String> = params
            .get("platforms")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|p| p.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();

        let (structure, embedded) = Self::params_structure_embedded(params);
        // Building each backend is a real cross-build — minutes on a cold cache — so a caller that
        // would rather create the project now and build later can say so. Default on, because the
        // gaps this catches (a missing `#![no_std]`, a dependency at the wrong major) are otherwise
        // invisible until someone tries to build a board.
        let verify_backends = params
            .get("verifyBackends")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        // The HAL directory an application depends on: out of the registry for a HAL project, out of
        // a *sibling* project for an application. See the plan handler for the same field.
        let embedded_root = params
            .get("embeddedRoot")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let application = match Self::params_application(params) {
            Ok(application) => application,
            Err(e) => return serde_json::json!({ "error": e }),
        };
        // **The door the reviewed design came through**, when the caller knows it: recorded by the
        // scaffold as the decision behind the composition it writes, and not derivable on the other
        // side — a spec does not say who chose it.
        let design_source = match Self::params_design_source(params) {
            Ok(source) => source,
            Err(e) => return serde_json::json!({ "error": e }),
        };

        let result: Result<_, String> = async {
            let (t, r) = tokio::sync::oneshot::channel();
            let _ = deps
                .project_creation_tx
                .clone()
                .send(ProjectCreationMessage::ScaffoldProject {
                    project_name,
                    root_dir: PathBuf::from(&root_dir),
                    language,
                    platforms,
                    structure,
                    embedded_root,
                    embedded,
                    application,
                    design_source,
                    reply_to: t,
                })
                .await;
            r.await.map_err(|e| format!("lost: {}", e))
        }
        .await;
        match result {
            Ok(Ok(spec)) => {
                let mut value = serde_json::to_value(&spec)
                    .unwrap_or(serde_json::json!({ "error": "serialize" }));
                // Then the backends, where this machine can build them. Never an error and never a
                // failure of the scaffold: the project exists either way, and what the caller needs
                // to know is which of its backends were actually checked.
                let verification = if verify_backends {
                    self.verify_scaffolded_backends(std::path::Path::new(&root_dir), &value)
                        .await
                } else {
                    Vec::new()
                };
                if !verification.is_empty() {
                    if let Some(obj) = value.as_object_mut() {
                        obj.insert(
                            "backend_verification".to_string(),
                            serde_json::Value::Array(verification),
                        );
                    }
                }
                value
            }
            Ok(Err(e)) => serde_json::json!({"error": e.to_string()}),
            Err(e) => serde_json::json!({"error": e}),
        }
    }

    /// `createProject/Fill` — constrained LLM fill of a materialized scaffold.
    /// Build each backend the scaffold just wrote, where this machine has its toolchain.
    ///
    /// The scaffold's own verification, and the same three-valued discipline the fill leg uses: a
    /// backend is either **built**, **reported as broken** with the compiler's words, or **not
    /// built** with the reason (`thumbv6m-none-eabi` is not installed, the ESP-IDF SDK is absent).
    /// The distinction matters most right here — a wizard that failed to create a project because the
    /// user's board SDK is not installed would be wrong, and a wizard that silently claimed the
    /// backends compile would be worse.
    ///
    /// This is what caught the scaffold's own gaps by hand (`#![no_std]` missing, the wrong
    /// `embedded-hal` major, `cortex-m` undeclared); doing it here means the next such gap is visible
    /// when the project is created rather than the first time someone builds a board.
    async fn verify_scaffolded_backends(
        &self,
        root: &Path,
        spec: &serde_json::Value,
    ) -> Vec<serde_json::Value> {
        let Some(files) = spec.get("files").and_then(|files| files.as_array()) else {
            return Vec::new();
        };
        let root_str = root.to_string_lossy().to_string();

        // The contract crate's name is the `-hal` one; every backend is `<hal>-<family>`. Read from
        // the paths that were written rather than re-deriving the naming rule.
        let hal = files
            .iter()
            .filter_map(|file| file.get("path").and_then(|p| p.as_str()))
            .find_map(|path| {
                let name = path.strip_prefix("crates/")?.split('/').next()?;
                name.ends_with("-hal").then(|| name.to_string())
            });
        let Some(hal) = hal else {
            return Vec::new();
        };

        // Which registry id serves each family: the spec carries the ids the user chose, and the
        // family comes from the registry exactly as it did at scaffold time.
        let targets: Vec<String> = spec
            .get("platform_targets")
            .and_then(|t| t.as_array())
            .map(|ids| {
                ids.iter()
                    .filter_map(|id| id.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();

        let mut families: Vec<(String, String)> = Vec::new();
        for path in files
            .iter()
            .filter_map(|file| file.get("path").and_then(|p| p.as_str()))
        {
            let Some(name) = path
                .strip_prefix("crates/")
                .and_then(|r| r.split('/').next())
            else {
                continue;
            };
            let Some(family) = name.strip_prefix(&format!("{hal}-")) else {
                continue;
            };
            if family == "std" || families.iter().any(|(known, _)| known == family) {
                continue;
            }
            let platform = targets.iter().find(|id| {
                crate::platform::Platform::from_registry(id)
                    .and_then(|platform| platform.family)
                    .is_some_and(|f| f == family)
            });
            if let Some(platform) = platform {
                families.push((family.to_string(), platform.clone()));
            }
        }
        families.sort();
        self.build_scaffolded_families(&root_str, &hal, &families)
            .await
    }

    /// The build half of [`Self::verify_scaffolded_backends`]: one result per family, never an error
    /// — the scaffold has already happened and nothing here may undo it.
    async fn build_scaffolded_families(
        &self,
        root: &str,
        hal: &str,
        families: &[(String, String)],
    ) -> Vec<serde_json::Value> {
        if families.is_empty() {
            return Vec::new();
        }
        // No explicit `build_analyze`: `build_build` analyses on demand when the store is empty,
        // which is where that ordering requirement belongs (the store is best-effort, so asking for
        // the analyse here and then building would still be able to miss).
        let mut out = Vec::new();
        for (family, platform) in families {
            let package = format!("{hal}-{family}");
            let built = self
                .call_tool_json(
                    "build_build",
                    serde_json::json!({
                        "path": root,
                        "platform": platform,
                        "package": package,
                        "mode": "debug",
                    }),
                )
                .await;
            match built.get("success").and_then(|value| value.as_bool()) {
                Some(true) => out.push(serde_json::json!({
                    "family": family,
                    "platform": platform,
                    "crate": package,
                    "built": true,
                })),
                Some(false) => {
                    let output = built
                        .get("output")
                        .and_then(|value| value.as_str())
                        .unwrap_or_default();
                    let tail: Vec<&str> = output.lines().rev().take(30).collect();
                    out.push(serde_json::json!({
                        "family": family,
                        "platform": platform,
                        "crate": package,
                        "built": false,
                        "errors": tail.into_iter().rev().collect::<Vec<_>>().join("\n"),
                    }));
                }
                // The build module refused before compiling: no toolchain for this target, or no
                // module for this platform. *Not checked* — never broken code.
                None => out.push(serde_json::json!({
                    "family": family,
                    "platform": platform,
                    "crate": package,
                    "built": serde_json::Value::Null,
                    "not_built": built
                        .get("error")
                        .and_then(|value| value.as_str())
                        .unwrap_or("the build did not run"),
                })),
            }
        }
        out
    }

    async fn handle_create_project_fill(&self, params: &serde_json::Value) -> serde_json::Value {
        let (deps, _ffi_state) = match self.ffi_deps() {
            Ok(d) => d,
            Err(e) => return serde_json::json!({"error": e}),
        };

        let goal = params
            .get("goal")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let root_dir = params
            .get("rootDir")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let spec: crate::subsystems::build::build_manager::ScaffoldSpec = params
            .get("spec")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();
        // The library this project is built against: out of a *sibling* project, the same field the
        // plan and the scaffold take. Read for its `SPIRE.md`.
        let library_root = params
            .get("embeddedRoot")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);

        let result: Result<_, String> = async {
            let (t, r) = tokio::sync::oneshot::channel();
            let _ = deps
                .project_creation_tx
                .clone()
                .send(ProjectCreationMessage::FillProject {
                    goal,
                    root_dir: PathBuf::from(root_dir),
                    spec,
                    library_root,
                    reply_to: t,
                })
                .await;
            r.await.map_err(|e| format!("lost: {}", e))
        }
        .await;
        match result {
            Ok(Ok(plan)) => {
                serde_json::to_value(plan).unwrap_or(serde_json::json!({"error": "serialize"}))
            }
            Ok(Err(e)) => serde_json::json!({"error": e.to_string()}),
            Err(e) => serde_json::json!({"error": e}),
        }
    }

    /// `createProject/GenerateSpec` — SpireApp requirements pass: derive a
    /// VALIDATED AppSpec JSON contract from the goal (self-healed against
    /// `spec::validate`). Writes nothing to disk; the spec drives the later
    /// fill/codegen phase.
    async fn handle_create_project_generate_spec(
        &self,
        params: &serde_json::Value,
    ) -> serde_json::Value {
        let (deps, _ffi_state) = match self.ffi_deps() {
            Ok(d) => d,
            Err(e) => return serde_json::json!({"error": e}),
        };

        let project_name = params
            .get("projectName")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let goal = params
            .get("goal")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        let result: Result<_, String> = async {
            let (t, r) = tokio::sync::oneshot::channel();
            let _ = deps
                .project_creation_tx
                .clone()
                .send(ProjectCreationMessage::GenerateAppSpec {
                    project_name,
                    goal,
                    reply_to: t,
                })
                .await;
            r.await.map_err(|e| format!("lost: {e}"))
        }
        .await;
        match result {
            Ok(Ok(spec)) => {
                serde_json::to_value(spec).unwrap_or(serde_json::json!({"error": "serialize"}))
            }
            Ok(Err(e)) => serde_json::json!({"error": e.to_string()}),
            Err(e) => serde_json::json!({"error": e}),
        }
    }

    /// `createProject/BriefApplication` — the **design brief**: a description in, a
    /// [`DesignBrief`](crate::build::application_spec::DesignBrief) out, for the description-first
    /// flow's first step.
    ///
    /// Deliberately earlier and much smaller than a composition: no board, no library and no
    /// decomposition — only what the description says the application has to do. A brief and a spec
    /// are different answers to different questions, and the brief stops exactly where the board step
    /// begins: it names the capabilities the application needs and the units it expects, and never a
    /// board, a resource, a driver or a wiring edge.
    ///
    /// Nothing is written, and the only thing required is `description` — the person's own words. The
    /// answer is `{ "brief": … }`; every capability in the brief's `requires` has been checked against
    /// the vocabulary, so a path the caller receives is one the rest of the system knows — and the
    /// message structures it decided are in `contracts`, held to the field rules a `messages:` declaration
    /// is held to, because those are the one part of a brief the compose leg carries straight into the
    /// design (`promote_contracts`) rather than asking a model for again.
    async fn handle_create_project_brief_application(
        &self,
        params: &serde_json::Value,
    ) -> serde_json::Value {
        let description = params
            .get("description")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if description.is_empty() {
            return serde_json::json!({
                "error": "`description` is required — the brief is read out of the person's own words"
            });
        }

        let brief = match self.brief_application(&description).await {
            Ok(brief) => brief,
            Err(e) => return serde_json::json!({ "error": e }),
        };

        match serde_json::to_value(&brief) {
            Ok(brief) => serde_json::json!({ "brief": brief }),
            Err(e) => {
                serde_json::json!({ "error": format!("the brief could not be serialized: {e}") })
            }
        }
    }

    /// `createProject/ComposeApplication` — **the chat's composition door**: the brief and the board
    /// read into a validated composition, so a conversation produces the `composition.spire` itself
    /// rather than only guidance towards one.
    ///
    /// It is the second leg of the description-first flow, and the only difference from
    /// `createProject/ParseComposition` is where the spec comes from: there, a person wrote the file;
    /// here, [`compose_application`](crate::build::application_spec::compose_application) reads the
    /// brief and the board into one. What comes back is the structure the review step already handles —
    /// `spec`, `marker`, `board`, `board_resolved`, `note`, `wiring` — plus `composition`, the YAML
    /// the scaffold can take as the file a person opens, so nothing downstream needs a second reading
    /// of a composed design.
    ///
    /// `brief` (or a `description` to read one from) and `board` are required. The brief is held to
    /// `application_spec::validate_brief` **before** the model is asked anything — its `contracts` become
    /// structure in the design, so a brief that does not hold together is the caller's to fix, not a
    /// composition's to repair — and the message structures it decided are carried into the answer by
    /// `application_spec::promote_contracts`, whether or not the model declared them itself. The board
    /// must be in this machine's catalogue: a composition is resolved against it, so a board nobody holds
    /// would let the model invent the wiring the resolution exists to check. An optional `libraryRoot`
    /// gives the model the library's components and `SPIRE.md`, so `source: existing` is a claim it can
    /// check rather than a guess.
    ///
    /// An optional `rootDir` **writes the composition into that tree** as `composition.spire`, through
    /// [`write_composition`](crate::build::idf_projects::write_composition), and the answer then carries
    /// `file: { path, written, note }`. This is what makes a composed design survive its turn: a
    /// composition that lives only in an answer is a design no tree has, and the tree's own file is the
    /// authority every later leg reads (`idf_projects::design_for_scaffold`). A file that holds a comment
    /// or a hand edit is kept byte for byte and `note` says so — a redesign does not overwrite the one
    /// file in a tree a person edits.
    async fn handle_create_project_compose_application(
        &self,
        params: &serde_json::Value,
    ) -> serde_json::Value {
        use crate::build::application_spec::{board_from_json, compose_application, DesignBrief};
        use crate::build::board_compat::{check, BoardFacts};
        use crate::build::idf_projects::render_composition;

        // **The brief.** Handed in already, or read out of the description — the same leg the UI's
        // brief step calls, so a chat that never showed the brief still starts from one.
        let brief = if let Some(value) = params.get("brief").filter(|value| !value.is_null()) {
            match serde_json::from_value::<DesignBrief>(value.clone()) {
                Ok(brief) => brief,
                Err(e) => {
                    return serde_json::json!({
                        "error": format!(
                            "`brief` is not a design brief ({e}) — see createProject/BriefApplication"
                        )
                    })
                }
            }
        } else {
            let description = params
                .get("description")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if description.is_empty() {
                return serde_json::json!({
                    "error": "createProject/ComposeApplication needs 'brief', or a 'description' to \
                              read one from"
                });
            }
            match self.brief_application(&description).await {
                Ok(brief) => brief,
                Err(e) => return serde_json::json!({ "error": e }),
            }
        };

        // **The board**, required and in the catalogue — see the doc comment for why.
        let Some(board_value) = params.get("board").filter(|value| !value.is_null()) else {
            return serde_json::json!({
                "error": "createProject/ComposeApplication needs 'board': the board the application \
                          is built for, as {board, chip, bsp}"
            });
        };
        let board = match board_from_json(board_value) {
            Ok(board) => board,
            Err(e) => return serde_json::json!({ "error": e }),
        };
        let facts = match BoardFacts::load(board.board.trim()) {
            Ok(facts) => facts,
            Err(e) => return serde_json::json!({ "error": e }),
        };

        // **The library**, when a caller names one: what it has, and what its author wrote about
        // using it. Absent, every component the design writes is a stub — said in the request rather
        // than guessed as `existing`. What the library *has* is read from the tree; what each
        // component *provides* is read from its record, through the library's own store — the same
        // handle every other leg of a component's contract uses, so the compose prompt is given the
        // record and not the render of it.
        let library = match params
            .get("libraryRoot")
            .or_else(|| params.get("library"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|root| !root.is_empty())
            .map(str::to_string)
        {
            Some(root) => {
                let root = std::path::PathBuf::from(root);
                let graph = self.component_graph_for(&root).await;
                Some(crate::build::idf_projects::library_facts(&graph, &root).await)
            }
            None => None,
        };
        let name = params
            .get("name")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or("the application");

        let spec = match compose_application(
            &brief,
            &facts,
            library.as_ref(),
            name,
            |prompt| async move { self.plan_completion(prompt).await },
        )
        .await
        {
            Ok(spec) => spec,
            Err(e) => return serde_json::json!({ "error": e }),
        };

        // **The board is the caller's, not the model's guess.** A composition is resolved against
        // the board it states, and the wiring was already checked against the facts loaded from the
        // caller's board — so the design is stamped with that board rather than failing a model that
        // repeated the chip but dropped the id. The stamp changes what the file **says**, not what
        // was verified: `compose_application` checked the units against these same facts.
        //
        // Only the fields the caller stated are stamped, so a `hal` or an `sdkconfig` the caller left
        // out stays the model's (the board's abstraction is a design decision, not a hardware fact).
        let mut spec = spec;
        spec.board.board = board.board.clone();
        spec.board.chip = board.chip.clone();
        if !board.bsp.trim().is_empty() {
            spec.board.bsp = board.bsp.clone();
        }
        if !board.hal.trim().is_empty() {
            spec.board.hal = board.hal.clone();
        }
        if !board.sdkconfig.is_empty() {
            spec.board.sdkconfig = board.sdkconfig.clone();
        }

        let report = check(&spec, &facts);
        let composition = match render_composition(&spec) {
            Ok(composition) => composition,
            Err(e) => return serde_json::json!({ "error": e }),
        };

        // **The file, when the caller named the tree it belongs in.** A composition that lives only in
        // this answer is a design no tree has: the next leg reads the tree, finds a design that says
        // something else (or nothing at all), and no part of the round trip says so. So a `rootDir` is
        // written through the one rule a composition is ever replaced by
        // ([`write_composition`](crate::build::idf_projects::write_composition)) — a file that holds
        // hand edits is kept and the answer says which file to edit.
        //
        // A tree that cannot take the file is **reported, not raised**: the composition is this door's
        // product, and a mistyped root must not lose it.
        let file = params
            .get("rootDir")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|root| !root.is_empty())
            .map(|root| {
                use crate::build::idf_projects::{write_composition, COMPOSITION_FILE};
                let directory = std::path::Path::new(root);
                let path = directory.join(COMPOSITION_FILE);
                let (written, note) = match write_composition(directory, &composition) {
                    Ok(write) => (write.written, write.note),
                    Err(e) => (false, Some(e)),
                };
                serde_json::json!({
                    "path": path.to_string_lossy(),
                    "written": written,
                    "note": note,
                })
            });

        let marker = spec.framework.marker_line();
        match serde_json::to_value(&spec) {
            Ok(spec) => {
                let mut answer = serde_json::json!({
                    "spec": spec,
                    "composition": composition,
                    "marker": marker,
                    "source": DesignSource::Model.as_str(),
                    "board": report.board,
                    "board_resolved": report.resolved,
                    "note": report.note,
                    "wiring": report.wiring,
                });
                if let (Some(file), Some(object)) = (file, answer.as_object_mut()) {
                    object.insert("file".to_string(), file);
                }
                answer
            }
            Err(e) => serde_json::json!({
                "error": format!("the composition could not be serialized: {e}")
            }),
        }
    }

    /// `createProject/ParseComposition` — a **composition a person already wrote**, read into the
    /// design by the same rules a project's own file is read by.
    ///
    /// A `composition.spire` is the file the scaffold writes and a person edits, so someone who has
    /// one — or who wants to start from the worked example — hands it to this door rather than
    /// describing it again in prose.
    ///
    /// Nothing here re-implements the reading: [`application_spec::parse_composition`] is the same
    /// parser [`idf_projects::read_application`](crate::build::idf_projects::read_application) reads a
    /// project's file with, and [`design_that_holds_together`](crate::build::idf_projects::design_that_holds_together)
    /// is the same six-rule check — so a composition handed in through this door is held to exactly
    /// what one read off a tree is. A file that does not parse, or parses and does not hold together,
    /// is refused **by name** with every broken rule at once, before any tree exists.
    ///
    /// Nothing is written, and no board, library or description is needed: a composition *states* its
    /// board. The answer carries the spec, the marker line the application will state its framework
    /// with, and the door itself (`composition_file`), which is the one thing about a design a spec
    /// cannot say.
    ///
    /// It also carries the **board's answer** — `board`, `board_resolved`, `wiring` — because a design
    /// is held against the board it names
    /// ([`board_compat`](crate::build::board_compat)): a resource on a bus the board does not wire, or
    /// on an address a fitted part already holds, is refused above; the wiring that *does* resolve is
    /// shown here, so the review reads `sen66 on i2c (sda=GPIO7, scl=GPIO8) at 0x6B` rather than a bus
    /// name nobody can check. A board this machine's catalogue does not hold is `board_resolved: false`
    /// with a note, not an error: the catalogue is a fact about the machine.
    fn handle_create_project_parse_composition(params: &serde_json::Value) -> serde_json::Value {
        use crate::build::application_spec::parse_composition;
        use crate::build::idf_projects::{design_that_holds_together, COMPOSITION_FILE};

        let text = params
            .get("text")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        if text.trim().is_empty() {
            return serde_json::json!({
                "error": "createProject/ParseComposition needs 'text': the contents of a \
                          composition.spire — YAML of the form {framework, board, resources, \
                          messages, units, wiring}"
            });
        }

        // The file's own name, when the caller knows it, so a refusal names the file to open rather
        // than this step. A caller reading the text without a name (a paste, a fixture) gets the name
        // the file would have had.
        let name = params
            .get("name")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or(COMPOSITION_FILE);

        let spec = match parse_composition(text) {
            Ok(spec) => spec,
            Err(e) => {
                return serde_json::json!({ "error": format!("{name} is not a composition: {e}") })
            }
        };
        let spec = match design_that_holds_together(name, spec) {
            Ok(spec) => spec,
            Err(e) => return serde_json::json!({ "error": e }),
        };

        // **What the board says about it.** The refusal above already carries every problem; what is
        // left is the answer a reviewer *wants* — the pins this board gives each resource's bus, so
        // the wiring is read against a schematic rather than assumed. A board this machine's catalogue
        // does not hold answers `board_resolved: false` with a note, rather than an empty list with no
        // explanation.
        let report = crate::build::board_compat::check_spec(&spec);

        // The marker and the door travel with the spec: the marker is the exact CMake line the
        // scaffold writes, and the door is what the scaffold records as the decision behind the
        // composition. Nothing is written here — the decision is recorded where the design is
        // accepted.
        let marker = spec.framework.marker_line();
        match serde_json::to_value(&spec) {
            Ok(spec) => serde_json::json!({
                "spec": spec,
                "marker": marker,
                "source": DesignSource::CompositionFile.as_str(),
                "board": report.board,
                "board_resolved": report.resolved,
                "note": report.note,
                "wiring": report.wiring,
            }),
            Err(e) => serde_json::json!({
                "error": format!("the composition could not be serialized: {e}")
            }),
        }
    }

    /// `createProject/SaveComposition` — **a composition edited in place**, held to the same rules
    /// before it lands.
    ///
    /// The composition panel's save. Its answer is [`Self::handle_create_project_parse_composition`]'s
    /// answer plus `file`: done this way, the refusals a person reads under the editor and the rules the
    /// file is held to when it is written are *one* answer rather than two readings that would have to
    /// be kept agreeing — which is the whole reason the panel validates through the core instead of
    /// growing a YAML reader of its own (risk 4 of `docs/in-app-application-authoring.md`).
    ///
    /// `rootDir` is the tree the composition belongs to — the name `ComposeApplication` writes through,
    /// with `root` accepted because the reading door beside it names it that. Writing goes through
    /// [`idf_projects::save_composition`], which checks before it writes and lets the record follow the
    /// file, so a save leaves the tree's three statements of its design in agreement.
    fn handle_create_project_save_composition(params: &serde_json::Value) -> serde_json::Value {
        let root = params
            .get("rootDir")
            .or_else(|| params.get("root"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|root| !root.is_empty());
        let Some(root) = root else {
            return serde_json::json!({
                "error": "createProject/SaveComposition needs 'rootDir': the project whose \
                          composition.spire is being edited"
            });
        };
        let text = params
            .get("text")
            .and_then(|v| v.as_str())
            .unwrap_or_default();

        // The reading first — its refusal is the answer when the text does not hold together, and it is
        // the same sentence the panel shows while typing.
        let mut answer = Self::handle_create_project_parse_composition(params);
        if answer.get("error").is_some() {
            return answer;
        }
        match crate::build::idf_projects::save_composition(std::path::Path::new(root), text) {
            Ok(write) => {
                if let Some(object) = answer.as_object_mut() {
                    object.insert(
                        "file".to_string(),
                        serde_json::json!({
                            "path": write.path.display().to_string(),
                            "written": write.written,
                            "note": write.note,
                        }),
                    );
                }
                answer
            }
            Err(e) => serde_json::json!({ "error": e }),
        }
    }

    /// `project/applicationDesign` — **the design a project states, read back for reading only.**
    ///
    /// The composition panel's whole answer: what the application in front of the user is *made of*. It
    /// is the same reading `idf_component_edit` builds a unit's Write from
    /// ([`idf_projects::read_application`](crate::build::idf_projects::read_application)), so what is
    /// shown here is what the code is written from — a viewer that resolved the design a second way could
    /// show an architecture the units are not built from.
    ///
    /// **It writes nothing**, which is why it reads through `read_application` and not its settling
    /// sibling: a person looking at a design is not a leg that is about to write a tree, and a read that
    /// rewrote the record beside the composition would make opening the panel a change.
    ///
    /// The answer carries the three things a viewer needs. `spec` is the design itself, so it can be
    /// shown a field at a time; `yaml` is
    /// [`idf_projects::render_composition`](crate::build::idf_projects::render_composition) of it — the
    /// composition **as the file holds it**, which is the text shown beneath the reading; and `file` names
    /// which of the two files on the tree it came from (`composition.spire` is the source a person edits,
    /// `SPIRE.application.json` the record an application scaffolded before it carries), so the viewer can
    /// name the file to open to change the design.
    ///
    /// `Ok(None)` is an answer rather than a failure — a tree nobody has designed yet states nothing — and
    /// it comes back with nulls, for the caller to say so. A composition that is there and does not hold
    /// together is an error, exactly as it is for the edit leg: a viewer that fell back to the record when
    /// the file was broken would show a design the tree does not have.
    fn handle_project_application_design(params: &serde_json::Value) -> serde_json::Value {
        use crate::build::idf_projects::{
            read_application, render_composition, APPLICATION_FILE, COMPOSITION_FILE,
        };

        let root = params
            .get("root")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .trim()
            .to_string();
        if root.is_empty() {
            return serde_json::json!({
                "error": "project/applicationDesign needs 'root': the project whose design is to be read"
            });
        }
        let root = std::path::PathBuf::from(root);

        let spec = match read_application(&root) {
            Ok(spec) => spec,
            Err(e) => return serde_json::json!({ "error": e }),
        };
        let Some(spec) = spec else {
            // Nothing stated rather than a failure: a project before its design states no design, and a
            // null file says the same about *where* it would be.
            return serde_json::json!({ "file": null, "spec": null, "yaml": null });
        };

        // Which file holds the design is the thing to open to change it, so it travels with the design.
        let file = if root.join(COMPOSITION_FILE).is_file() {
            COMPOSITION_FILE
        } else {
            APPLICATION_FILE
        };
        // **The composition as the file holds it** — the file's own bytes, not a re-render of them.
        // The difference is a comment: a render drops it, and a panel that edits this text would then
        // save a design with a person's notes removed. Where no composition exists the record is the
        // design, and its render is the most the tree can be shown as.
        let yaml = if file == COMPOSITION_FILE {
            match std::fs::read_to_string(root.join(COMPOSITION_FILE)) {
                Ok(text) => text,
                Err(e) => {
                    return serde_json::json!({ "error": format!("{COMPOSITION_FILE} could not be read: {e}") })
                }
            }
        } else {
            match render_composition(&spec) {
                Ok(yaml) => yaml,
                Err(e) => return serde_json::json!({ "error": e }),
            }
        };
        match serde_json::to_value(&spec) {
            Ok(spec) => serde_json::json!({ "file": file, "spec": spec, "yaml": yaml }),
            Err(e) => serde_json::json!({
                "error": format!("the design could not be serialized: {e}")
            }),
        }
    }

    /// `project/componentSpec` — **what a component is**, read back for reading only.
    ///
    /// The component pane's whole answer: the fill prose the edit box starts from, the kind, the device
    /// the facts are looked up by, the capabilities it provides, and the corpus documents it was
    /// written from. `yaml` is the `SPIRE.component.yaml` projection of the same spec, and `file` names
    /// the copy on the tree when one has been written — the file to open to see it beside the code.
    ///
    /// **It writes nothing**, which is why a component that predates this graph is *implied* from its
    /// own `CMakeLists.txt` rather than backfilled here: a person looking at a component is not a leg
    /// that is about to write one, and opening the pane must not change the graph. `stored` says which
    /// of the two answered, so a caller can tell "the spec that was decided" from "the least the tree
    /// states".
    ///
    /// The record travels beside the spec (`record` + `freshness`) exactly as an application's design
    /// record does beside its composition: a spec edited since its decision must say so rather than
    /// read as decided.
    async fn handle_project_component_spec(&self, params: &serde_json::Value) -> serde_json::Value {
        use crate::subsystems::project::{component_persist, component_provenance, component_spec};

        let root = params
            .get("root")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .trim()
            .to_string();
        let name = params
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .trim()
            .to_string();
        if root.is_empty() || name.is_empty() {
            return serde_json::json!({
                "error": "project/componentSpec needs 'root' (the library or application) and 'name' (the component or unit) to read"
            });
        }
        let root = std::path::PathBuf::from(root);
        let library = crate::build::edit_history::library_name(&root.to_string_lossy());
        // The library's specs live in the library's own store; an application's in the open
        // project's graph.
        let graph = self.component_graph_for(&root).await;

        let (spec, stored) =
            match component_persist::load_component_spec(&graph, &library, &name).await {
                Ok(Some(spec)) => (Some(spec), true),
                Ok(None) => {
                    let dir = root
                        .join("components")
                        .join(crate::build::idf_projects::ident_of(&name));
                    if !dir.is_dir() {
                        return serde_json::json!({
                            "error": format!(
                                "{} has no component '{}': there is no components/{} directory.",
                                root.display(),
                                crate::build::idf_projects::ident_of(&name),
                                crate::build::idf_projects::ident_of(&name)
                            )
                        });
                    }
                    // `implied_component_spec` also refuses a manifest that states no kind. That is
                    // an **answer** here rather than an error: the pane already shows "states no
                    // kind" from the tree, and a component nobody described has no contract to
                    // display. `spec: null` says so without pretending otherwise. It reads the tree
                    // and the catalogue only — a `SPIRE.component.yaml` beside it is a projection of a
                    // record this graph does not hold, not a contract to show.
                    (
                        component_persist::implied_component_spec(&root, &name).ok(),
                        false,
                    )
                }
                Err(e) => return serde_json::json!({ "error": e }),
            };

        // The kind is the manifest's, and a spec that disagrees describes a different component —
        // shown as an error rather than as a contract nobody holds.
        if let Some(spec) = &spec {
            if let Err(e) = component_persist::check_kind(&root, spec) {
                return serde_json::json!({ "error": e });
            }
        }

        let record = match &spec {
            None => None,
            Some(_) => {
                match component_persist::load_component_record(&graph, &library, &name).await {
                    Ok(record) => record,
                    Err(e) => return serde_json::json!({ "error": e }),
                }
            }
        };
        let freshness = match &spec {
            Some(spec) => component_spec::freshness(record.as_ref(), spec),
            None => DesignFreshness::Absent,
        };
        let record_json = match &record {
            None => serde_json::Value::Null,
            Some(record) => serde_json::json!({
                "source": record.decision.source.as_str(),
                "version": record.decision.version,
                "decided_at": record.decision.decided_at.to_rfc3339(),
                "fingerprint": record.decision.fingerprint,
            }),
        };
        let yaml = spec.as_ref().map(component_spec::render_yaml);
        // The same check the row (`project/componentStatus`) and the audit report, so a pane opened on
        // a component says whether its record can be followed without a second call — and offers the
        // one door that clears it. A shipped component's record is the template's, and a component
        // nobody has described has no record to follow. The `SPIRE.component.yaml` beside it is not
        // part of the answer: it is the projection of this record, so a copy that has fallen behind is
        // an export to regenerate, not a fault to report.
        let problems = match &spec {
            Some(spec) if !crate::build::idf_projects::is_framework_component(&name) => {
                component_provenance::problems(&root, &name, spec)
            }
            _ => Vec::new(),
        };
        let file = root
            .join("components")
            .join(crate::build::idf_projects::ident_of(&name))
            .join(component_persist::COMPONENT_SPEC_FILE);
        serde_json::json!({
            "spec": spec
                .as_ref()
                .and_then(|spec| serde_json::to_value(spec).ok())
                .unwrap_or(serde_json::Value::Null),
            "yaml": yaml,
            // The file a person would open, only when it is actually there: a path that does not exist
            // is not something a viewer should offer to open.
            "file": file.is_file().then_some(component_persist::COMPONENT_SPEC_FILE),
            "stored": stored,
            "record": record_json,
            "freshness": freshness_json(&freshness),
            // Why the record cannot be followed, in the check's own words — the same sentences
            // `idf_component_audit` reports and `idf_component_repair` acts on.
            "problems": problems,
        })
    }

    /// **What state each component of a library is in** — the navigator's rows, in one answer.
    ///
    /// The list is the tree's (`components/*` carrying a manifest), so a component the graph has never
    /// seen still gets a row, and each row's contract state comes from the same functions
    /// `project/componentSpec` answers with. `idf-component/history` is where the full history of one
    /// component lives; a row carries only its newest run's verdict, because that is the fact a list can
    /// show and a pane is what a reader opens for the rest.
    ///
    /// **Read-only**, and that is the point: drawing a list is not a leg about to write one, so nothing
    /// here is stored, decided or backfilled.
    async fn handle_project_component_status(
        &self,
        params: &serde_json::Value,
    ) -> serde_json::Value {
        let root = params
            .get("root")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .trim();
        if root.is_empty() {
            return serde_json::json!({
                "error": "project/componentStatus needs 'root' (the library whose components to read)"
            });
        }
        // The library's own store: read-only, and open even with no project open.
        let root = std::path::PathBuf::from(root);
        let graph = self.component_graph_for(&root).await;
        match crate::subsystems::project::component_status::component_statuses(&graph, &root).await
        {
            Ok(components) => serde_json::json!({ "components": components }),
            Err(error) => serde_json::json!({ "error": error }),
        }
    }

    /// The reviewed composition a `createProject/*` pass runs against: **the tree's**, and the caller's
    /// copy only for a tree that states none.
    ///
    /// One rule, obeyed in both directions. The resolution is
    /// [`idf_projects::design_in_force`](crate::build::idf_projects::design_in_force) — the same one the
    /// legs that *write* a tree ask through `design_for_scaffold` — so a pass cannot report on a project
    /// checked against a design the tree does not have. `composition.spire` is the file a person edits,
    /// so the copy a caller is still holding is a **fallback** here rather than the authority: a project
    /// can state its design in full with nobody left holding a copy, and a pass that insisted on being
    /// handed one would refuse to run on the application that states it best. A caller whose copy is out
    /// of date is told rather than silently obeyed (`design_in_force` warns), because the answer it would
    /// otherwise receive describes a different application.
    ///
    /// Reading here settles nothing: these passes check and correct a tree they did not write, and the
    /// leg that is about to write one — the fill's planner — is where the record is brought into
    /// agreement with the composition (see `idf_projects::read_application_and_sync_record`).
    ///
    /// `Err` is the JSON `error` object as it stands: every one of them is a complaint about the
    /// *request*, which is the caller's to fix.
    fn application_for_pass(
        params: &serde_json::Value,
        caller: &str,
        root: &std::path::Path,
    ) -> Result<crate::build::application_spec::ApplicationSpec, serde_json::Value> {
        let requested = match params.get("application").filter(|value| !value.is_null()) {
            Some(application) => match serde_json::from_value(application.clone()) {
                Ok(spec) => Some(spec),
                // The copy is unusable, which is the request's problem and not the tree's: said here
                // rather than passed through the resolver, so a malformed copy is never quietly
                // replaced by the tree's design.
                Err(e) => {
                    return Err(serde_json::json!({
                        "error": format!("{caller}: 'application' is not an application spec: {e}")
                    }))
                }
            },
            None => None,
        };
        match crate::build::idf_projects::design_in_force(root, requested) {
            Ok(Some(spec)) => Ok(spec),
            // Neither the request nor the tree states a design, so there is nothing to run against —
            // and answering that with a pass is how a project nobody designed is declared correct.
            Ok(None) => Err(serde_json::json!({
                "error": format!(
                    "{caller} needs 'application' (the reviewed decomposition) and 'rootDir' (the tree \
                     it was written into): this tree carries no composition and no record, so there is \
                     no design to run against"
                )
            })),
            // A tree whose own composition does not parse is a refusal, not a fall-through: the file a
            // person edits is not readable, and carrying on with something else is how a project is
            // checked against a design it does not have.
            Err(e) => Err(serde_json::json!({ "error": format!("{caller}: {e}") })),
        }
    }

    /// `createProject/VerifyApplication` — the design's composition against the sources the fill wrote.
    ///
    /// A *structural* check, and the reason it exists is a live run: the fill was handed the reviewed
    /// `actors` decomposition, the framework's own idiom and the library's headers, and answered with one
    /// flat FreeRTOS poll loop and its own `Sps30`/`Sht20` classes. Nothing caught it, because a flat loop
    /// **compiles** — so the five things that *are* checkable without reading the code as a person would
    /// are checked here: the framework's idiom, a component of the design re-declared in `main/` (see
    /// `idf_projects::composition_gaps`), a bus the tree never opened (see
    /// `idf_projects::unopened_bus_seams`), a bus handle the fill **invented** for a published component
    /// (see `idf_projects::invented_bus_seams`), and a `spawn` whose arguments disagree with the
    /// constructor it calls (see `idf_projects::spawn_argument_gaps`). The caller is told rather than
    /// handed a plausible wrong application.
    ///
    /// The check itself writes nothing and repairs nothing: what to do about a gap is the caller's, and a
    /// second fill is not obviously the answer (see `idf_projects::composition_gaps`). The **door** can
    /// repair one when it is asked to — see [`CoordinatorActor::handle_verify_application`].
    ///
    /// The design is the tree's, and the caller's copy only for a tree that states none — see
    /// [`CoordinatorActor::application_for_pass`] — which is what lets a project whose composition was
    /// written by hand be checked without anyone holding a copy of it, and keeps the check from being
    /// answered by a copy the tree does not carry. Writing nothing is kept exactly: this reads the
    /// composition and never settles the record beside it.
    ///
    /// The root and the **design it checked** come back with the gaps instead of the caller resolving
    /// them a second time: the answer to "does the decision still stand?" is about the same design as
    /// these gaps, and a second read of `composition.spire` would be a second design if a person is
    /// editing while the pass runs.
    fn verify_application_against(
        params: &serde_json::Value,
    ) -> Result<
        (
            std::path::PathBuf,
            crate::build::application_spec::ApplicationSpec,
            Vec<String>,
        ),
        serde_json::Value,
    > {
        let root = params
            .get("rootDir")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .trim()
            .to_string();
        if root.is_empty() {
            return Err(serde_json::json!({
                "error": "createProject/VerifyApplication needs 'rootDir': the application the \
                          composition was to be written into"
            }));
        }
        let root = std::path::PathBuf::from(root);
        let spec = Self::application_for_pass(params, "createProject/VerifyApplication", &root)?;
        let mut gaps = crate::build::idf_projects::composition_gaps(&root, &spec);
        // And the bus the tree was supposed to open. It is a gap of the same kind — a structural fact
        // about the sources rather than a judgement of their style — and it is the one a fill leaves
        // with **no other symptom**: the application compiles, spawns every unit, starts, and reads
        // nothing, so nothing but this can tell a caller that it never connected. See
        // `idf_projects::unopened_bus_seams`.
        gaps.extend(
            crate::build::idf_projects::unopened_bus_seams(&root, &spec)
                .into_iter()
                .map(|seam| seam.message()),
        );
        // And the handle a fill **invented**: a `published` component is a managed dependency with no
        // `<id>.hpp` and no `BusHandle`, so a `radio::BusHandle` in `main/` is not a seam to open but a
        // type nothing declares — a build failure waiting for the fill. The two are reported apart
        // because the fix is different, and because a tree can have both, as the live `sen66-reader` did.
        gaps.extend(crate::build::idf_projects::invented_bus_seams(&root, &spec));
        // And the wiring's agreement with itself: each `spawn` passes its constructor's parameters in the
        // order the header declares them, and a fill that adds, drops, reorders or retypes one leaves the
        // call site and the header disagreeing — a disagreement only a compiler would otherwise report, as
        // an error on a template argument rather than on the line that wrote it. See
        // `idf_projects::spawn_argument_gaps`.
        gaps.extend(crate::build::idf_projects::spawn_argument_gaps(
            &root, &spec,
        ));
        Ok((root, spec, gaps))
    }

    /// The pass's answer as it goes over the wire: **whether the composition landed** (`ok`, and the
    /// gaps that say why not) and **whether the decision behind that design still stands** (`freshness`).
    ///
    /// Two questions in one answer, and deliberately not the same kind of thing: `ok` is about the tree
    /// and it asks the caller to do something, while a stale or absent decision is a fact about the
    /// project's history that nothing in the tree is wrong about. One structure for the two, so the second is
    /// never written as though it moved the first.
    fn verify_application_answer(
        gaps: &[String],
        freshness: serde_json::Value,
    ) -> serde_json::Value {
        serde_json::json!({ "ok": gaps.is_empty(), "gaps": gaps, "freshness": freshness })
    }

    /// `createProject/VerifyApplication`, with the graph added to it — the one part of this pass that
    /// cannot be answered out of the tree.
    ///
    /// The structural half is pure and answers what the tree says ([`Self::verify_application_against`]).
    /// What this adds is the **decision recorded behind that design**, which the leg that accepted the
    /// design stored (`project_creation::store_accepted_design`) and which no file in the tree carries:
    /// *does the decision still describe the application in front of me?*
    ///
    /// **Answered against the design the tree states** — the one the check above just ran against — and
    /// not against the copy the graph keeps beside the record. That pair agrees by construction (the
    /// accepting leg writes it together), so asking there can only ever be told the store agrees with
    /// itself. `composition.spire` is the file a person edits, and an edit since the decision is exactly
    /// what reads `stale` here.
    ///
    /// **Nothing here can fail the pass.** A graph that cannot be reached, a record that is stored and
    /// broken, a tree the graph has never seen: each is something `freshness` *says* (`unknown`, with the
    /// reason) and `ok` is left exactly as the structural check left it. A stale design is not a broken
    /// tree — editing the composition is the supported way to change a design — so a caller that could
    /// not tell the two apart could act on neither.
    ///
    /// **`refill: true` asks the check to clear what it finds, first.** A gap that names a file is one edit
    /// away from cleared, and the caller holding this answer is often the one that cannot make it — a sheet
    /// that has just watched a fill write the tree has nothing to offer a person but a line number and an
    /// editor, and everything it needs to try the fix itself. So this leg can run the same rounds the build
    /// door runs ([`Self::settle_composition_gaps`]) and answer with `refill` saying what they did.
    ///
    /// **Off by default**, unlike the build door, and the asymmetry is the point: a build's promise is a
    /// built application, so repairing is what it is *for*; a check that writes without being asked is one
    /// whose answer a caller can no longer compare against the tree it just named. The gaps in the answer
    /// are always the tree's gaps **after** the rounds, so `ok` stays the tree's verdict rather than the
    /// repair's.
    async fn handle_verify_application(&self, params: &serde_json::Value) -> serde_json::Value {
        let (root, spec, gaps) = match Self::verify_application_against(params) {
            Ok(checked) => checked,
            Err(error) => return error,
        };
        let mut report = CompositionRefill::default();
        let gaps = if gaps.is_empty() || !Self::refill_requested(params, false) {
            gaps
        } else {
            self.settle_composition_gaps(params, &root, gaps, &mut report, true)
                .await
        };
        let freshness = self.design_freshness(params, &root, &spec).await;
        let gaps_now = gaps.len();
        report.attach(Self::verify_application_answer(&gaps, freshness), gaps_now)
    }

    /// **Does the decision behind a design still describe it?** — read out of the memory graph, as this
    /// pass answers it.
    ///
    /// `unknown` is the one state here that is not a [`DesignFreshness`]: it is this *reader* saying it
    /// could not ask (a record that is stored and broken, a tree whose root names no project), and it is
    /// kept apart from `absent` for the same reason `absent` is kept apart from `stale`. A screen that
    /// said "nobody has decided this" for a graph it never reached would be inventing a history for a
    /// project that has one.
    async fn design_freshness(
        &self,
        params: &serde_json::Value,
        root: &std::path::Path,
        spec: &crate::build::application_spec::ApplicationSpec,
    ) -> serde_json::Value {
        let Some(project_name) = Self::params_project_name(params, root) else {
            return serde_json::json!({
                "state": "unknown",
                "why": "the tree's root has no name, so there is nothing to look its decision up by"
            });
        };
        match crate::subsystems::project::composition_persist::load_design_freshness_against(
            &self.memory_graph_tx,
            &project_name,
            spec,
        )
        .await
        {
            Ok(freshness) => freshness_json(&freshness),
            Err(why) => serde_json::json!({ "state": "unknown", "why": why }),
        }
    }

    /// `createProject/FinalizeManifest` — the manifest's dependencies, settled against the composition
    /// the fill actually wrote.
    ///
    /// The scaffold states the design's dependencies *before* any of it exists, and the board's BSP is
    /// the one it can only be guessing at: a design names a board, but only the composition says whether
    /// it drives the board's peripherals. A composition that reaches for none — a sensor-only app whose
    /// display and touch are still stubs — otherwise downloads and compiles the BSP's whole peripheral
    /// stack and dead-strips every byte of it, which is the first build's minutes rather than its
    /// seconds.
    ///
    /// It **writes** `main/idf_component.yml` — the one file it is here to correct — and answers with the
    /// dependencies it now declares, so the caller can report them. Called after the fill has been
    /// executed and before the build; see `idf_projects::finalize_application_manifest`.
    ///
    /// The design is the tree's, and the caller's copy only for a tree that states none, by the rule every
    /// `createProject/*` pass follows — see [`CoordinatorActor::application_for_pass`]. A manifest
    /// corrected against no design at all would be a manifest corrected against nothing, so that stays
    /// a refusal.
    fn finalize_manifest(params: &serde_json::Value) -> serde_json::Value {
        let root = params
            .get("rootDir")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .trim()
            .to_string();
        if root.is_empty() {
            return serde_json::json!({
                "error": "createProject/FinalizeManifest needs 'rootDir': the application whose \
                          dependencies follow from its composition"
            });
        }
        let spec = match Self::application_for_pass(
            params,
            "createProject/FinalizeManifest",
            std::path::Path::new(&root),
        ) {
            Ok(spec) => spec,
            Err(error) => return error,
        };
        match crate::build::idf_projects::finalize_application_manifest(
            std::path::Path::new(&root),
            &spec,
        ) {
            Ok(dependencies) => serde_json::json!({ "ok": true, "dependencies": dependencies }),
            Err(e) => serde_json::json!({ "error": e }),
        }
    }

    /// **The gate a build of a composition passes before anything is compiled.**
    ///
    /// Exactly [`Self::verify_application_against`] plus the one decision that belongs to *building*:
    /// a tree that carries gaps is not built. Splitting it out is what lets the refusal be tested
    /// without a toolchain — the reason `verify_application_against` is static in the first place — and
    /// keeps the handler to the order of the legs.
    ///
    /// The refusal is returned as [`CompositionRefusal`] rather than as the answer on the wire, because
    /// the two structures it can take are **not the same refusal**: a tree that is not this design's
    /// application is a wrong request or a wrong design, while a tree that carries gaps is that
    /// application with a file's worth of disagreement in it. A caller decodes one structure either way
    /// ([`CompositionRefusal::into_answer`]); only this side has to tell them apart, and the leg that
    /// repairs the gaps needs the second one's files.
    fn composition_build_gate(
        params: &serde_json::Value,
    ) -> Result<
        (
            std::path::PathBuf,
            crate::build::application_spec::ApplicationSpec,
            Vec<String>,
        ),
        CompositionRefusal,
    > {
        let (root, spec, gaps) = match Self::verify_application_against(params) {
            Ok(checked) => checked,
            // A refusal that arrives as an error is still **the composition leg answering** — a tree with
            // no `composition.spire`, or one whose design does not hold together — and a caller reading
            // `phase` must not have to know which of the two structures a refusal came back in. Both carry the
            // phase; the reason is in `gaps` and in `error` so neither reader has to look twice.
            Err(reason) => {
                let message = reason.get("error").cloned().unwrap_or(reason);
                return Err(CompositionRefusal::NotAnApplication(serde_json::json!({
                    "ok": false,
                    "phase": "composition",
                    "gaps": [message.clone()],
                    "error": message,
                })));
            }
        };
        // A caller that has seen the gaps and still wants the compiler's opinion says so. The default
        // refuses, because the compiler would answer "it builds" about a tree nobody designed.
        let force = params
            .get("force")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if !gaps.is_empty() && !force {
            return Err(CompositionRefusal::Gaps { root, gaps });
        }
        Ok((root, spec, gaps))
    }

    /// The answer a tree that carries gaps gets, built in one place so the gate and the leg that gives up
    /// on repairing it cannot answer in two different structures.
    fn gaps_refusal(gaps: Vec<String>) -> serde_json::Value {
        let count = gaps.len();
        serde_json::json!({
            "ok": false,
            "phase": "composition",
            "gaps": gaps,
            "error": format!(
                "the tree does not match its composition: {count} gap(s), and each one names the file \
                 and the line it is on. Nothing was built — fix them, then ask again; \
                 `force: true` builds the tree as it stands.",
            ),
        })
    }

    /// Put a round back, byte for byte, and answer the files that were put back.
    ///
    /// A write that cannot be undone is logged and left out of the list rather than reported as reverted:
    /// the caller reads `reverted` to know what is **not** changed, and a file that is still rewritten
    /// under that heading would be the one lie this report could tell.
    fn restore_originals(
        root: &std::path::Path,
        originals: &[(std::path::PathBuf, String)],
    ) -> Vec<String> {
        let mut reverted: Vec<String> = Vec::new();
        for (path, original) in originals {
            match std::fs::write(path, original) {
                Ok(()) => reverted.push(
                    path.strip_prefix(root)
                        .map(|rel| rel.to_string_lossy().to_string())
                        .unwrap_or_else(|_| path.to_string_lossy().to_string()),
                ),
                Err(e) => tracing::warn!(
                    "[COORDINATOR] a composition refill could not be put back: {}: {e}",
                    path.display()
                ),
            }
        }
        tracing::info!(
            "[COORDINATOR] composition refill round put back {} file(s): {reverted:?}",
            reverted.len()
        );
        reverted
    }

    /// **One round of the gap repair**: every file the gaps name, rewritten once, written as a fill would
    /// have written it.
    ///
    /// Answers the bytes each write replaced, so the loop can put a round back that did not help; the
    /// per-file refusals and the gaps no file answers are recorded in `report` as they are found. The
    /// permission model has already been applied
    /// ([`crate::build::generic_helpers::composition_refill_plan`]) — every target here is a file the
    /// scaffold left open, **or the entry point it finished** — so this loop's only decision is what to do
    /// with each answer.
    ///
    /// The write goes through [`crate::build::idf_projects::prepare_filled_source`], the same call the
    /// fill's executor makes: a refill must not be able to write what a fill could not have. The entry
    /// point is the one file where "what a fill could have" is the wrong question — the fill is locked out
    /// of it — so its answer is held to the wiring that made it structural instead
    /// ([`crate::build::idf_projects::wiring_removed`]).
    async fn refill_composition_gaps(
        &self,
        root: &std::path::Path,
        spec: &crate::subsystems::build::build_manager::ScaffoldSpec,
        gaps: &[String],
        report: &mut CompositionRefill,
    ) -> Vec<(std::path::PathBuf, String)> {
        use crate::build::generic_helpers::{composition_refill_plan, composition_refill_prompt};

        let plan = composition_refill_plan(root, &spec.fill_roots, &spec.structural_files, gaps);
        for gap in &plan.unrepaired {
            report.note_unrepaired(gap);
        }
        let mut originals: Vec<(std::path::PathBuf, String)> = Vec::new();
        if plan.targets.is_empty() {
            return originals;
        }
        // The design the files have to match, read once for the round: one read means one design, even
        // when a person is editing `composition.spire` while this runs.
        let design =
            std::fs::read_to_string(root.join(crate::build::idf_projects::COMPOSITION_FILE)).ok();
        self.activity(
            "llm",
            "verify",
            "info",
            format!(
                "Composition gaps: {} across {} file(s) — repairing",
                gaps.len(),
                plan.targets.len()
            ),
            None,
        );

        for target in &plan.targets {
            let relative = target
                .path
                .strip_prefix(root)
                .map(|path| path.to_string_lossy().to_string())
                .unwrap_or_else(|_| target.path.to_string_lossy().to_string());
            let content = match std::fs::read_to_string(&target.path) {
                Ok(content) => content,
                Err(e) => {
                    report.refused.push(serde_json::json!({
                        "path": relative,
                        "reason": format!("cannot read it: {e}"),
                    }));
                    continue;
                }
            };
            // What the scaffold wrote here, when it differs from what stands there now: the wiring the
            // rest of the tree agrees with. Absent for a file no fill touched, and for one the scaffold
            // never emitted — both of which teach the model nothing.
            let scaffold = spec
                .files
                .iter()
                .find(|file| file.path == relative)
                .map(|file| file.content.as_str())
                .filter(|written| *written != content);
            let prompt = composition_refill_prompt(
                &relative,
                &content,
                &target.gaps,
                design.as_deref(),
                scaffold,
            );
            match self.llm_rewrite(&relative, prompt).await {
                Ok((proposed, syntax_ok, _usage)) if syntax_ok => {
                    let proposed = crate::build::idf_projects::prepare_filled_source(
                        &relative,
                        &proposed,
                        &spec.files,
                    );
                    // **The scaffold's wiring survives the answer.** A target that is the scaffold's own
                    // entry point is the one structural file this leg may write, and what made it
                    // structural is what the answer may not take away: the units it spawned and the
                    // openers its handles came from. The normalizer above restores arguments and a bus
                    // placeholder; a deleted `spawn` or a substituted opener it cannot see, and both
                    // compile. So the check is a set comparison against the file as it stands, and a
                    // disagreement is refused rather than written — the same list, and the same
                    // consequence, as a rewrite that did not parse.
                    if let Some(removed) =
                        crate::build::idf_projects::wiring_removed(&content, &proposed)
                    {
                        report.refused.push(serde_json::json!({
                            "path": relative,
                            "reason": removed,
                        }));
                        continue;
                    }
                    // An answer identical to the file is not a rewrite. Writing it would still count as
                    // one, and the round's verdict ("did it help?") would be read off a write that
                    // changed nothing.
                    if proposed == content {
                        report.refused.push(serde_json::json!({
                            "path": relative,
                            "reason": "the rewrite changed nothing, so nothing was written",
                        }));
                        continue;
                    }
                    if let Err(e) = std::fs::write(&target.path, &proposed) {
                        report.refused.push(serde_json::json!({
                            "path": relative,
                            "reason": format!("cannot write it: {e}"),
                        }));
                        continue;
                    }
                    report.note_rewritten(&relative);
                    originals.push((target.path.clone(), content));
                }
                // A proposal that does not parse is refused rather than written — `llm_rewrite` already
                // spent a second attempt on it with the syntax error quoted back.
                Ok(_) => report.refused.push(serde_json::json!({
                    "path": relative,
                    "reason": "the rewrite did not parse, so it was not written",
                })),
                Err(e) => report.refused.push(serde_json::json!({
                    "path": relative,
                    "reason": e,
                })),
            }
        }
        originals
    }

    /// The **scaffold spec the tree was written from**, read out of the memory graph — the permission a
    /// refill has, and the reason one was stored (see `composition_persist`'s module doc).
    ///
    /// The two answers that are not a spec are told apart because they are different facts: a store that
    /// was never written (`Ok(None)` — a tree scaffolded before a spec could be kept, or one created by
    /// hand) and a store that cannot be read (`Err` — a record that exists and is broken). Neither is
    /// repaired: a refill with no permission model would be a model writing into a tree nobody told it
    /// the structure of.
    ///
    /// `spec` in the request is **not** consulted here. Unlike `createProject/RepairFromBuild` — where
    /// the caller holds the spec because it has just scaffolded — this door is asked about a tree that
    /// already exists, and a caller's copy could be any spec at all.
    async fn scaffold_for_refill(
        &self,
        params: &serde_json::Value,
        root: &std::path::Path,
    ) -> Result<Option<crate::subsystems::build::build_manager::ScaffoldSpec>, String> {
        let Some(project_name) = Self::params_project_name(params, root) else {
            return Err(
                "the tree's root has no name, so there is nothing to look its scaffold up by"
                    .to_string(),
            );
        };
        match crate::subsystems::project::composition_persist::load_scaffold_spec(
            &self.memory_graph_tx,
            &project_name,
        )
        .await
        {
            Ok(stored) => Ok(stored),
            Err(why) => Err(format!(
                "the scaffold for '{project_name}' is stored and cannot be read: {why}"
            )),
        }
    }

    /// Whether this call may spend a model turn on a gap at all — `refill`, with the default the **door's
    /// own promise** implies.
    ///
    /// The two doors that repair answer differently, and both defaults are the honest one for their job:
    /// the build door repairs unless told not to, because its promise is a built application and a refusal
    /// only a person with an editor could clear is a dead end for it; the verify door repairs only when
    /// asked, because a *check* that writes without being asked is one whose answer a caller cannot
    /// compare against the tree it just named.
    fn refill_requested(params: &serde_json::Value, default: bool) -> bool {
        params
            .get("refill")
            .and_then(|v| v.as_bool())
            .unwrap_or(default)
    }

    /// How many rounds a refill may take: the `maxRounds` the compiler loop takes, clamped tighter —
    /// because a round here rewrites **every** file the gaps name, so a second one only helps when the
    /// first changed the tree in a way its own gaps did not predict.
    fn refill_rounds(params: &serde_json::Value) -> usize {
        params
            .get("maxRounds")
            .and_then(|v| v.as_u64())
            .unwrap_or(1)
            .clamp(1, 3) as usize
    }

    /// **The refill loop, shared by the two doors that run it** — rewrite every file the gaps name, ask the
    /// same check again, and keep only a round that strictly reduced the count.
    ///
    /// Answers the gaps the tree carries once the loop stops, and fills `report` as it goes. A round is
    /// judged by [`Self::verify_application_against`] re-run over the same request — the check the caller
    /// was refused by, and the one the build door's gate adds nothing to but its own decision to refuse.
    /// **The permission is the scaffold's, which is why one is kept.** The spec stored when this tree was
    /// scaffolded is read back here ([`Self::scaffold_for_refill`]) and its `fill_roots` /
    /// `structural_files` decide what may be rewritten — the same rule the fill's executor applies, so a
    /// refill is confined to what a fill could have written. A tree whose scaffold was never stored, or
    /// one whose record is unreadable, is repaired **not at all**.
    ///
    /// Four things bound the loop, and each is a way it stops before spending a call:
    ///
    ///  * `refill_allowed` — false is the caller saying no model turn belongs in this call;
    ///  * no target — every gap names a locked file, or none names a file at all (`composition_gaps`'s
    ///    "this tree is not that composition" sentences). There is nothing to rewrite, and the refusal is
    ///    the honest answer;
    ///  * `maxRounds` — see [`Self::refill_rounds`];
    ///  * **strict improvement**, the rule every model write in a build loop here follows: a round that
    ///    does not leave strictly fewer gaps is put back byte for byte and the loop stands. A loop that
    ///    could keep a non-improving round is one that could walk a tree downhill a round at a time.
    ///
    /// `report.rounds == 0` when it returns is the loop saying it never reached a model, which is what
    /// makes the field absent from the answer rather than a report of a repair that never happened.
    async fn settle_composition_gaps(
        &self,
        params: &serde_json::Value,
        root: &std::path::Path,
        mut gaps: Vec<String>,
        report: &mut CompositionRefill,
        refill_allowed: bool,
    ) -> Vec<String> {
        let rounds = Self::refill_rounds(params);
        // The bytes the round in flight replaced, so a round that did not help can be put back. Cleared —
        // not reverted — the moment a round earns them.
        let mut originals: Vec<(std::path::PathBuf, String)> = Vec::new();
        let mut gaps_before = 0usize;
        let mut stopped = false;
        loop {
            // **Did the round in flight help?** Only a read of the files can say, so the caller's own check
            // is run again here: its answer is what the next round is handed — or, when the loop stops,
            // what the caller is finally told.
            if !originals.is_empty() {
                gaps = match Self::verify_application_against(params) {
                    Ok((_, _, read)) => read,
                    // A tree that is no longer this design's application ends the loop on the gaps it last
                    // read: mid-round that can only happen if a rewrite broke the tree's own design, which
                    // no target of `composition_refill_plan` can reach.
                    Err(_) => return gaps,
                };
                if gaps.len() < gaps_before {
                    originals.clear();
                } else {
                    report.reverted = Self::restore_originals(root, &originals);
                    // What was written and then put back is not a change: the caller reads these two lists
                    // as "what is different now" and "what was undone", so a path belongs to one of them.
                    report
                        .rewritten
                        .retain(|path| !report.reverted.iter().any(|back| back == path));
                    originals.clear();
                    self.activity(
                        "llm",
                        "verify",
                        "warning",
                        format!(
                            "✗ Composition refill: {} gap(s) after the rewrite, {} before — put back",
                            gaps.len(),
                            gaps_before
                        ),
                        None,
                    );
                    // The gaps the caller is told have to describe the tree that is on disk **now** — the
                    // one the put-back restored — because the gaps of the state that was just undone name
                    // a line nobody can find. A check that cannot answer falls back to the read above.
                    gaps = match Self::verify_application_against(params) {
                        Ok((_, _, read)) => read,
                        Err(_) => gaps,
                    };
                    return gaps;
                }
            }

            if stopped || !refill_allowed || report.rounds >= rounds {
                return gaps;
            }
            let stored = match self.scaffold_for_refill(params, root).await {
                Ok(stored) => stored,
                Err(why) => {
                    tracing::warn!("[COORDINATOR] composition refill refused: {why}");
                    return gaps;
                }
            };
            let Some(spec) = stored else {
                tracing::info!(
                    "[COORDINATOR] composition gaps in {} left alone: the scaffold this tree was written \
                     from was never stored, so nothing says what a model may rewrite",
                    root.display()
                );
                return gaps;
            };
            report.rounds += 1;
            if report.gaps_before == 0 {
                report.gaps_before = gaps.len();
            }
            gaps_before = gaps.len();
            originals = self
                .refill_composition_gaps(root, &spec, &gaps, report)
                .await;
            // A round that wrote nothing cannot have helped, and the next one would put the same question
            // to the same tree: every target was unreadable or answered unchanged, so the loop is done.
            if originals.is_empty() {
                stopped = true;
            }
        }
    }

    /// **The gate, and the one repair a refusal may ask for before it is final.**
    ///
    /// The gaps [`Self::verify_application_against`] finds are facts about *files*: a bus handle still
    /// value-initialised at `main/main.cpp:12`, a `spawn` whose arguments disagree with the constructor
    /// beside it. A caller refused the build of its own application is holding a sentence it can act on
    /// only if it is a person with an editor — so the leg that can write a file asks a model for the
    /// rewrite instead, once per file the gaps name, and asks the gate again. The rounds are
    /// [`Self::settle_composition_gaps`], shared with [`Self::handle_verify_application`]; what is this
    /// door's own is the two answers it wraps around them — an opened build, or the refusal.
    ///
    /// `force: true` never reaches any of this: the gate opens, the tree is built as it stands, and no
    /// model is asked.
    async fn composition_gate_with_refill(
        &self,
        params: &serde_json::Value,
    ) -> Result<OpenedComposition, serde_json::Value> {
        let (root, gaps) = match Self::composition_build_gate(params) {
            // Opened first time: either the tree had nothing to repair, or the caller forced the build
            // past gaps it knows about. Either way no round ran, and the report is the absent one.
            Ok((root, spec, gaps)) => {
                return Ok(OpenedComposition {
                    refill: CompositionRefill::default().answer(gaps.len()),
                    root,
                    spec,
                    gaps,
                })
            }
            Err(CompositionRefusal::NotAnApplication(answer)) => return Err(answer),
            // The spec the gate carried is not the one a refill may use: that one comes from the store
            // (`scaffold_for_refill`), because a tree that already exists is not necessarily the tree the
            // caller has a spec for.
            Err(CompositionRefusal::Gaps { root, gaps }) => (root, gaps),
        };

        let mut report = CompositionRefill::default();
        // The gate is asked once more rather than the loop's own last read being trusted: it is the same
        // call that refused the tree, so the answer below is about the tree on disk **now**, whichever way
        // the rounds ended.
        let _ = self
            .settle_composition_gaps(
                params,
                &root,
                gaps,
                &mut report,
                Self::refill_requested(params, true),
            )
            .await;
        match Self::composition_build_gate(params) {
            Ok((root, spec, gaps)) => Ok(OpenedComposition {
                refill: report.answer(gaps.len()),
                root,
                spec,
                gaps,
            }),
            Err(CompositionRefusal::NotAnApplication(answer)) => Err(answer),
            Err(CompositionRefusal::Gaps { gaps, .. }) => {
                let gaps_now = gaps.len();
                Err(report.attach(Self::gaps_refusal(gaps), gaps_now))
            }
        }
    }

    /// `createProject/BuildComposition` — **a composition in, a compiled application out.**
    ///
    /// The legs a composition needs to become something that builds already exist, one call each:
    /// the design against the tree ([`Self::verify_application_against`]), the manifest settled from
    /// what the composition actually reaches for ([`Self::finalize_manifest`]), and the build with the
    /// coordinator's repair loop ([`CoordinatorActor::handle_build_autofix`], which keeps a rewrite only
    /// when the error count strictly fell). What did not exist was the **order**, and the fact that
    /// nothing could ask for it in one word — so a person holding a `composition.spire` had to know
    /// which three doors to knock on, in which order, and read three answers to know whether their
    /// application compiles. This door is those three, run in that order, answering with each leg —
    /// plus a fourth, **every unit's host test compiles and passes**
    /// ([`crate::build::idf_projects::verify_host_tests`]), because `idf.py build` never compiles
    /// `components/<unit>/test/` and the first headless recreate answered `ok: true` over a test that
    /// did not compile.
    ///
    /// **The design is the tree's** `composition.spire`, and the caller's copy only for a tree that
    /// states none — the rule every `createProject/*` pass follows, spelled out in
    /// [`CoordinatorActor::application_for_pass`]. A build run against a design the tree does not carry
    /// would be a build of something else.
    ///
    /// **A tree that does not match its design is refused, not built.** The gaps are structural (a
    /// component of the design re-declared in `main/`, a bus the tree never opened, a handle it
    /// invented) and a tree carrying them still *compiles* — so the compiler's silence would be the
    /// wrong answer to give. The gaps come back with `phase: "composition"`, and `force: true` builds
    /// anyway for a caller that wants the compiler's opinion of a tree it knows is imperfect.
    ///
    /// **A gap that names a file is repaired before the tree is refused.** The composition's own spec was
    /// kept when this tree was scaffolded, so the build door no longer hands an automated caller a
    /// refusal only a person with an editor could clear: it asks a model to rewrite the file each gap
    /// names, puts the round back if the gaps did not strictly fall, and answers with what it did in
    /// `refill` ([`Self::composition_gate_with_refill`]). `refill: false` asks for the refusal as it
    /// stands and spends no model turn.
    ///
    /// `settle: false` skips the manifest pass, and `repair: false` asks for a plain build
    /// (`build_build`) instead of the repair loop. Neither is off by default: the point of one call is
    /// that the ordinary answer is the whole pipeline. The answer carries `ok`, the phase that decided
    /// it, the gaps, the manifest's dependencies and the build's own report.
    async fn handle_build_composition(&self, params: &serde_json::Value) -> serde_json::Value {
        let OpenedComposition {
            root,
            spec,
            gaps,
            refill,
        } = match self.composition_gate_with_refill(params).await {
            Ok(opened) => opened,
            Err(refusal) => return refusal,
        };

        let root_dir = root.to_string_lossy().to_string();
        // The design is resolved once and handed to the manifest pass as well: a second read of the
        // composition could be a second design if a person is editing while this runs.
        let application = match serde_json::to_value(&spec) {
            Ok(application) => application,
            Err(e) => {
                return serde_json::json!({ "error": format!("the design could not be serialized: {e}") })
            }
        };

        let settle = params
            .get("settle")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let manifest = if settle {
            let reply = Self::finalize_manifest(&serde_json::json!({
                "rootDir": root_dir,
                "application": application,
            }));
            if let Some(error) = reply.get("error") {
                let mut answer = serde_json::json!({
                    "ok": false,
                    "phase": "manifest",
                    "gaps": gaps,
                    "error": error,
                });
                // The gap leg ran before this one, so its report belongs here too: a caller reading the
                // manifest's refusal is still looking at a tree a model may have rewritten.
                if let Some(refill) = refill.clone() {
                    answer["refill"] = refill;
                }
                return answer;
            }
            reply
        } else {
            serde_json::json!({ "ok": true, "dependencies": [], "skipped": true })
        };

        // The composition's own board decides the platform — the same rule the dashboard follows, and
        // the reason a composition states its board at all: a tree built for another target is a tree
        // whose errors are about the wrong chip.
        let chip = spec.board.chip.trim().to_string();
        let mut args = serde_json::json!({ "path": root_dir });
        if !chip.is_empty() {
            args["platform"] = serde_json::json!(chip);
            args["target"] = serde_json::json!(chip);
        }
        if let Some(rounds) = params.get("maxRounds") {
            args["maxRounds"] = rounds.clone();
        }

        let repair = params
            .get("repair")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let build = if repair {
            self.handle_build_autofix(&args).await
        } else {
            self.call_tool_json("build_build", args).await
        };
        // `build/autofix` answers `success`; the build manager's own answer is the same field when it
        // reports one, so an answer with no `error` and no `success: false` is a build that passed.
        let built = build
            .get("success")
            .and_then(|v| v.as_bool())
            .unwrap_or_else(|| build.get("error").is_none());

        // **The fourth leg: every unit's host test compiles and passes.**
        //
        // It is here because the third leg cannot answer it and the answer mattered: `idf.py build`
        // never compiles `components/<unit>/test/`, so a headless recreate of `sen66-ble` came back
        // `ok: true, phase: "built"` with a `hub_test.cpp` that constructs the abstract `ble::Host`.
        // A firmware that links and a test that does not is a unit whose protocol was never checked —
        // and the door is the only place that claims a tree is done.
        //
        // Run after the build rather than before: the build is minutes and this is seconds, and a
        // tree that does not build has nothing for a test to run against.
        let host_tests = crate::build::idf_projects::verify_host_tests(&root).await;
        let host_gaps = crate::build::idf_projects::host_test_gaps(&host_tests);
        let tests_ok = host_gaps.is_empty();
        let phase = if !built {
            "build"
        } else if !tests_ok {
            "host-tests"
        } else {
            "built"
        };
        let host_tests: Vec<serde_json::Value> = host_tests
            .iter()
            .map(|verdict| {
                serde_json::json!({
                    "component": verdict.component,
                    "compiled": verdict.compiled,
                    "passed": verdict.passed,
                    "diagnosis": verdict.diagnosis,
                })
            })
            .collect();
        let mut answer = serde_json::json!({
            "ok": built && tests_ok,
            "phase": phase,
            // The composition's gaps and the tests' gaps are the same field because they refuse the
            // same claim — "this tree is the design" — and a caller that reads one should not have to
            // know whether the refusal came from the design or from a unit.
            "gaps": gaps.into_iter().chain(host_gaps).collect::<Vec<String>>(),
            "platform": if chip.is_empty() { serde_json::Value::Null } else { serde_json::json!(chip) },
            "manifest": manifest,
            "build": build,
            "hostTests": host_tests,
        });
        // What the gap leg did, when it ran at all: a model rewrote files inside a call the caller asked
        // to *build*, so it is told in the answer it already decodes. Absent when no round ran — there
        // were no gaps, the caller forced the build, or it asked for no refill.
        if let Some(refill) = refill {
            answer["refill"] = refill;
        }
        answer
    }

    /// `createProject/RepairFromBuild` — a **build's errors back to the model**, as fill steps.
    ///
    /// The build belongs to the caller: it owns the toolchain and it is the one that knows how this
    /// machine builds. What the core owns is the other half — reading a compiler's output, deciding which
    /// *fillable* file each error belongs to, and asking for a whole-file rewrite of it under the same
    /// rules the fill wrote by.
    ///
    /// Two things make it belong here rather than in the caller. The first is the permission model: the
    /// scaffold's `fill_roots` say what a model may write, and a repair that could rewrite anything would
    /// be a repair that could break the manifest defining the build. The second is that the rewrite goes
    /// through `compile_fix_prompt` and `llm_rewrite`, which parses every proposal with tree-sitter and
    /// refuses one that does not parse — so a repair cannot write what the fill could not have.
    ///
    /// Like `createProject/Fill`, it **writes nothing**: it returns steps, and the caller executes them
    /// through `createProject/ExecutePlan`, which is where the structural guard lives. A diagnostic whose
    /// every candidate is a locked file or one the library owns comes back in `unrepaired` instead —
    /// that is a mistake for a person, not for another model turn.
    async fn handle_create_project_repair_from_build(
        &self,
        params: &serde_json::Value,
    ) -> serde_json::Value {
        use crate::build::generic_helpers::group_diagnostics;

        let root = params
            .get("rootDir")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .trim()
            .to_string();
        if root.is_empty() {
            return serde_json::json!({
                "error": "`rootDir` is required: the project the build ran in, and the one its paths \
                          are read against"
            });
        }
        let diagnostics = params
            .get("diagnostics")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .trim()
            .to_string();
        if diagnostics.is_empty() {
            return serde_json::json!({
                "error": "`diagnostics` is required: the build's own output, verbatim, so that the \
                          messages a repair repeats are the compiler's and not a summary of them"
            });
        }
        // The scaffold's spec, for the same reason `createProject/Fill` takes it: `fill_roots` is the
        // whole permission this repair has.
        let spec: crate::subsystems::build::build_manager::ScaffoldSpec = match params
            .get("spec")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
        {
            Some(spec) => spec,
            None => {
                return serde_json::json!({
                    "error": "`spec` is required: a repair may only touch the files the scaffold left \
                              open, and the spec is where that is written down"
                })
            }
        };

        let found = group_diagnostics(&diagnostics);
        if found.is_empty() {
            // A build whose output names no `error:` line has nothing to repair — a warning is not a
            // broken build — but the **structure** is the same as a repair's, because the caller decodes it
            // as one. See [`Self::repair_reply`].
            return Self::repair_reply(
                Vec::new(),
                0,
                Vec::new(),
                Vec::new(),
                "nothing to repair: the build's output names no `error:` line, so there is no compiler \
                 diagnostic to act on — a warning is not a broken build",
            );
        }
        self.repair_from_diagnostics(std::path::Path::new(&root), &spec, found)
            .await
    }

    /// **The one structure a repair answers in**, whichever answer the build earned.
    ///
    /// `steps`/`diagnostics`/`refused`/`unrepaired`/`next` are what the caller decodes, so both answers —
    /// a rewrite pass and "there was nothing to repair" — are built here and neither can drift from the
    /// other. They *had* drifted: the nothing-to-repair answer omitted the two lists it had no use for,
    /// and a warning-only build came back to the caller as "the repair could not run: Key 'refused' not
    /// found", taking the whole build→repair→rebuild verify down with it. A structure that is only ever
    /// built in one place cannot do that again.
    fn repair_reply(
        steps: Vec<crate::subsystems::project::project_creation::CreationStep>,
        diagnostics: usize,
        refused: Vec<serde_json::Value>,
        unrepaired: Vec<String>,
        next: &str,
    ) -> serde_json::Value {
        serde_json::json!({
            "steps": steps,
            "diagnostics": diagnostics,
            "refused": refused,
            "unrepaired": unrepaired,
            "next": next,
        })
    }

    /// The rewrite pass itself: one model call per **fillable** file the compiler named.
    ///
    /// Split from the handler so the handler reads as the contract (what is required, what is refused,
    /// what comes back) and this reads as the loop. Every file goes through `compile_fix_prompt` — which
    /// carries the file's current content and the compiler's own lines, including the `note:` lines that
    /// say what it expected — and then through `llm_rewrite`, whose tree-sitter gate is what makes it safe
    /// to hand the result to a writer.
    async fn repair_from_diagnostics(
        &self,
        root: &std::path::Path,
        spec: &crate::subsystems::build::build_manager::ScaffoldSpec,
        found: Vec<crate::build::generic_helpers::BuildDiagnostic>,
    ) -> serde_json::Value {
        use crate::build::generic_helpers::{
            compile_fix_prompt, related_sources, repairable_sources,
        };
        use crate::subsystems::project::project_creation::{
            CreationStep, CreationStepType, StepStatus,
        };

        let repairable = repairable_sources(root, &spec.fill_roots, &found);
        let mut steps: Vec<CreationStep> = Vec::new();
        let mut refused: Vec<serde_json::Value> = Vec::new();

        for (path, errors) in &repairable {
            let content = match std::fs::read_to_string(path) {
                Ok(content) => content,
                Err(e) => {
                    refused.push(serde_json::json!({
                        "path": path.to_string_lossy(),
                        "reason": format!("cannot read it: {e}")
                    }));
                    continue;
                }
            };
            // Every line of every diagnostic that named this file, notes included: the note saying what
            // the compiler expected is usually the whole repair.
            let lines: Vec<String> = errors
                .iter()
                .flat_map(|diagnostic| diagnostic.lines.clone())
                .collect();
            // The other fillable files this diagnostic named — read-only context, so a mismatch
            // spread across two files can be lined up in one pass instead of looping on one of them.
            let related = related_sources(root, &spec.fill_roots, errors, path);
            let prompt = compile_fix_prompt(&path.to_string_lossy(), &content, &lines, &related);
            match self.llm_rewrite(&path.to_string_lossy(), prompt).await {
                Ok((proposed, syntax_ok, _usage)) if syntax_ok => {
                    let relative = path
                        .strip_prefix(root)
                        .map(|p| p.to_string_lossy().to_string())
                        .unwrap_or_else(|_| path.to_string_lossy().to_string());
                    steps.push(CreationStep {
                        id: format!("repair-{}", steps.len() + 1),
                        step_type: CreationStepType::WriteSourceFile,
                        description: format!("Repair {relative} ({} compiler lines)", lines.len()),
                        status: StepStatus::Pending,
                        parameters: serde_json::json!({
                            // Absolute, which the executor takes as given; the structural guard
                            // normalizes it against the root either way.
                            "path": path.to_string_lossy(),
                            "content": proposed,
                        }),
                        result: None,
                    });
                }
                // A proposal that does not parse is refused rather than written — `llm_rewrite` already
                // spent a second attempt on it with the syntax error quoted back.
                Ok(_) => refused.push(serde_json::json!({
                    "path": path.to_string_lossy(),
                    "reason": "the rewrite did not parse, so it was not written"
                })),
                Err(e) => refused.push(serde_json::json!({
                    "path": path.to_string_lossy(),
                    "reason": e
                })),
            }
        }

        // What the compiler blamed on a file this repair may not touch — the library's headers, or the
        // scaffold's own. Reported by their first line, which is the compiler's, so the caller can show
        // a person exactly what has to be theirs.
        let unrepaired: Vec<String> = found
            .iter()
            .filter(|diagnostic| {
                repairable_sources(root, &spec.fill_roots, std::slice::from_ref(*diagnostic))
                    .is_empty()
            })
            .map(|diagnostic| diagnostic.lines.first().cloned().unwrap_or_default())
            .collect();

        Self::repair_reply(
            steps,
            found.len(),
            refused,
            unrepaired,
            "execute these steps (`createProject/ExecutePlan`) and build again: a repair that is not \
             rebuilt is a repair nobody checked",
        )
    }

    /// The **brief phase's LLM leg** — the one step of the description-first flow that needs a model
    /// and nothing else: no board, no library, no project, which is why the brief is read *before* any
    /// of the things a tree needs exists.
    ///
    /// Everything decided behind this call (the request, the capability check, the repair turn, the
    /// attempt limit) is in [`crate::build::application_spec::brief_application`], which is where it
    /// is tested without an LLM at all.
    async fn brief_application(
        &self,
        description: &str,
    ) -> Result<crate::build::application_spec::DesignBrief, String> {
        crate::build::application_spec::brief_application(description, |prompt| async move {
            self.plan_completion(prompt).await
        })
        .await
    }

    /// One round trip to the **planning** model, through the LLM actor's mailbox, so every LLM call in
    /// the app shares one actor-owned config and client. The single place the design and brief legs
    /// reach the model.
    async fn plan_completion(&self, prompt: String) -> Result<String, String> {
        let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
        if self
            .llm_tx
            .send(crate::actors::LlmMessage::Complete {
                prompt,
                role: spire_core::subsystems::llm::llm::LlmModelRole::Planning,
                reply_to: reply_tx,
            })
            .await
            .is_err()
        {
            return Err("LLM actor unavailable".to_string());
        }
        match reply_rx.await {
            Ok(Ok(text)) => Ok(text),
            Ok(Err(e)) => Err(format!("LLM error: {e}")),
            Err(e) => Err(format!("LLM reply lost: {e}")),
        }
    }

    /// `createProject/GenerateCode` — deterministic skeleton steps from a
    /// VALIDATED AppSpec (types/actors/FFI dispatch + Swift wrappers/screens,
    /// bridge-derived routing). Returns the `write_source_file` steps; the
    /// caller executes them via `createProject/ExecutePlan`.
    async fn handle_create_project_generate_code(
        &self,
        params: &serde_json::Value,
    ) -> serde_json::Value {
        let (deps, _ffi_state) = match self.ffi_deps() {
            Ok(d) => d,
            Err(e) => return serde_json::json!({"error": e}),
        };

        let project_name = params
            .get("projectName")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let spec: crate::subsystems::project::spec::AppSpec = match params
            .get("spec")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
        {
            Some(s) => s,
            None => return serde_json::json!({"error": "missing or invalid 'spec'"}),
        };

        let result: Result<_, String> = async {
            let (t, r) = tokio::sync::oneshot::channel();
            let _ = deps
                .project_creation_tx
                .clone()
                .send(ProjectCreationMessage::GenerateCode {
                    project_name,
                    spec,
                    reply_to: t,
                })
                .await;
            r.await.map_err(|e| format!("lost: {e}"))
        }
        .await;
        match result {
            Ok(Ok(steps)) => {
                serde_json::to_value(steps).unwrap_or(serde_json::json!({"error": "serialize"}))
            }
            Ok(Err(e)) => serde_json::json!({"error": e.to_string()}),
            Err(e) => serde_json::json!({"error": e}),
        }
    }

    /// `createProject/ExecutePlan` — execute the entire plan sequentially.
    async fn handle_create_project_execute_plan(
        &self,
        params: &serde_json::Value,
    ) -> serde_json::Value {
        let (deps, _ffi_state) = match self.ffi_deps() {
            Ok(d) => d,
            Err(e) => return serde_json::json!({"error": e}),
        };

        let root_dir = params
            .get("rootDir")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let steps: Vec<crate::subsystems::project::project_creation::CreationStep> = params
            .get("steps")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();

        let result: Result<_, String> = async {
            let (t, r) = tokio::sync::oneshot::channel();
            let _ = deps
                .project_creation_tx
                .clone()
                .send(ProjectCreationMessage::ExecutePlan {
                    root_dir: PathBuf::from(root_dir),
                    steps,
                    reply_to: t,
                })
                .await;
            r.await.map_err(|e| format!("lost: {}", e))
        }
        .await;
        match result {
            Ok(Ok(results)) => {
                serde_json::to_value(results).unwrap_or(serde_json::json!({"error": "serialize"}))
            }
            Ok(Err(e)) => serde_json::json!({"error": e.to_string()}),
            Err(e) => serde_json::json!({"error": e}),
        }
    }

    /// `createProject/ExecuteStep` — execute a single creation step.
    async fn handle_create_project_execute_step(
        &self,
        params: &serde_json::Value,
    ) -> serde_json::Value {
        let (deps, _ffi_state) = match self.ffi_deps() {
            Ok(d) => d,
            Err(e) => return serde_json::json!({"error": e}),
        };

        let root_dir = params
            .get("rootDir")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let step: crate::subsystems::project::project_creation::CreationStep = params
            .get("step")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or(crate::subsystems::project::project_creation::CreationStep {
                id: String::new(),
                step_type: crate::subsystems::project::project_creation::CreationStepType::Build,
                description: String::new(),
                status: crate::subsystems::project::project_creation::StepStatus::Pending,
                parameters: serde_json::json!({}),
                result: None,
            });

        let result: Result<_, String> = async {
            let (t, r) = tokio::sync::oneshot::channel();
            let _ = deps
                .project_creation_tx
                .clone()
                .send(ProjectCreationMessage::ExecuteStep {
                    root_dir: PathBuf::from(root_dir),
                    step,
                    reply_to: t,
                })
                .await;
            r.await.map_err(|e| format!("lost: {}", e))
        }
        .await;
        match result {
            Ok(Ok(res)) => {
                serde_json::to_value(res).unwrap_or(serde_json::json!({"error": "serialize"}))
            }
            Ok(Err(e)) => serde_json::json!({"error": e.to_string()}),
            Err(e) => serde_json::json!({"error": e}),
        }
    }

    /// `rag/*` RPCs — semantic search, interface lookup, domain/source listing,
    /// ingest. Routed to the RAG actor (which owns the default domain).
    async fn handle_rag(&self, method: &str, params: &serde_json::Value) -> serde_json::Value {
        let (deps, _ffi_state) = match self.ffi_deps() {
            Ok(d) => d,
            Err(e) => return serde_json::json!({"error": e}),
        };

        let rag_tx = deps.rag_tx.clone();

        match method {
            "rag/search" => {
                let domain = params
                    .get("domain")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let query = params
                    .get("query")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let top_k = params.get("top_k").and_then(|v| v.as_u64()).unwrap_or(5) as usize;
                let (t, r) = tokio::sync::oneshot::channel();
                let _ = rag_tx
                    .send(RagMessage::Query {
                        domain,
                        query,
                        top_k,
                        reply_to: t,
                    })
                    .await;
                match r.await {
                    Ok(Ok(v)) => serde_json::to_value(v).unwrap_or_default(),
                    Ok(Err(e)) => serde_json::json!({"error": e.to_string()}),
                    Err(e) => serde_json::json!({"error": format!("lost: {}", e)}),
                }
            }
            "rag/find-interfaces" => {
                let domain = params
                    .get("domain")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let query = params
                    .get("query")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let top_k = params.get("top_k").and_then(|v| v.as_u64()).unwrap_or(5) as usize;
                let (t, r) = tokio::sync::oneshot::channel();
                let _ = rag_tx
                    .send(RagMessage::FindInterfaces {
                        domain,
                        query,
                        top_k,
                        reply_to: t,
                    })
                    .await;
                match r.await {
                    Ok(Ok(v)) => serde_json::to_value(v).unwrap_or_default(),
                    Ok(Err(e)) => serde_json::json!({"error": e.to_string()}),
                    Err(e) => serde_json::json!({"error": format!("lost: {}", e)}),
                }
            }
            "rag/list-domains" => {
                let (t, r) = tokio::sync::oneshot::channel();
                let _ = rag_tx.send(RagMessage::ListDomains { reply_to: t }).await;
                match r.await {
                    Ok(Ok(v)) => serde_json::to_value(v).unwrap_or_default(),
                    Ok(Err(e)) => serde_json::json!({"error": e.to_string()}),
                    Err(e) => serde_json::json!({"error": format!("lost: {}", e)}),
                }
            }
            "rag/install-bundle-manifests" => {
                // Write each bundled manifest into the KnowledgeStore's scan dirs, so RagView
                // discovers it and its existing Ingest buttons build the corpus. The list itself
                // lives in `actors::rag_bundle` — the installer, the manifest tests, and the live
                // fill all read the same one, so "the bundle" cannot mean three different sets.
                //
                // Portable where it can be: the esp-rs/espressif corpora fetch from GitHub (cached),
                // and only the std corpus names a local path, because `espup` installs the toolchain
                // outside any project.
                let dir = spire_core::config::knowledge_dir();
                let installed = match crate::actors::rag_bundle::install_into(&dir) {
                    Ok(names) => names,
                    Err(e) => return serde_json::json!({ "error": e }),
                };
                serde_json::json!({ "success": true, "installed": installed })
            }
            "rag/list-manifests" => {
                let project_root = params
                    .get("project_root")
                    .and_then(|v| v.as_str())
                    .map(PathBuf::from)
                    .unwrap_or_default();
                let (t, r) = tokio::sync::oneshot::channel();
                let _ = rag_tx
                    .send(RagMessage::ListManifests {
                        project_root,
                        reply_to: t,
                    })
                    .await;
                match r.await {
                    Ok(Ok(v)) => serde_json::to_value(v).unwrap_or_default(),
                    Ok(Err(e)) => serde_json::json!({"error": e.to_string()}),
                    Err(e) => serde_json::json!({"error": format!("lost: {}", e)}),
                }
            }
            "rag/set-domain" => {
                let domain = params
                    .get("domain")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let domain = if domain.is_empty() {
                    None
                } else {
                    Some(domain)
                };
                // The RagActor owns the default domain (mailbox-serialized).
                let _ = rag_tx.send(RagMessage::SetDefaultDomain { domain }).await;
                serde_json::json!({"ok": true})
            }
            "rag/list-sources" => {
                let domain = params
                    .get("domain")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let (t, r) = tokio::sync::oneshot::channel();
                let _ = rag_tx
                    .send(RagMessage::ListSources {
                        domain,
                        reply_to: t,
                    })
                    .await;
                match r.await {
                    Ok(Ok(v)) => serde_json::to_value(v).unwrap_or_default(),
                    Ok(Err(e)) => serde_json::json!({"error": e.to_string()}),
                    Err(e) => serde_json::json!({"error": format!("lost: {}", e)}),
                }
            }
            "rag/ingest-graph-config" => {
                let manifest_path = params
                    .get("manifest_path")
                    .and_then(|v| v.as_str())
                    .map(PathBuf::from)
                    .unwrap_or_default();
                let project_root = params
                    .get("project_root")
                    .and_then(|v| v.as_str())
                    .map(PathBuf::from)
                    .filter(|p| !p.as_os_str().is_empty());
                let (t, r) = tokio::sync::oneshot::channel();
                let _ = rag_tx
                    .send(RagMessage::IngestGraphConfig {
                        manifest_path,
                        project_root,
                        reply_to: t,
                    })
                    .await;
                match r.await {
                    Ok(Ok(v)) => serde_json::to_value(v).unwrap_or_default(),
                    Ok(Err(e)) => serde_json::json!({"error": e.to_string()}),
                    Err(e) => serde_json::json!({"error": format!("lost: {}", e)}),
                }
            }
            "rag/reingest-graph-config" => {
                let manifest_path = params
                    .get("manifest_path")
                    .and_then(|v| v.as_str())
                    .map(PathBuf::from)
                    .unwrap_or_default();
                let project_root = params
                    .get("project_root")
                    .and_then(|v| v.as_str())
                    .map(PathBuf::from)
                    .filter(|p| !p.as_os_str().is_empty());
                let (t, r) = tokio::sync::oneshot::channel();
                let _ = rag_tx
                    .send(RagMessage::ReingestGraphConfig {
                        manifest_path,
                        project_root,
                        reply_to: t,
                    })
                    .await;
                match r.await {
                    Ok(Ok(v)) => serde_json::to_value(v).unwrap_or_default(),
                    Ok(Err(e)) => serde_json::json!({"error": e.to_string()}),
                    Err(e) => serde_json::json!({"error": format!("lost: {}", e)}),
                }
            }
            _ => serde_json::json!({"error": "unknown rag method"}),
        }
    }
}

impl CoordinatorActor {
    // ── spec-design RPC: per-project free-form design sessions ────────────
    // One SpecDesignActor per project (so several apps can be designed in
    // parallel); each is created lazily on first use and persists its
    // brainstorm to <config>/design/<project>.json.

    /// Lazily create / look up the design-session sender for a project.
    async fn spec_design_tx(
        &self,
        project_name: &str,
    ) -> Result<tokio::sync::mpsc::Sender<SpecDesignMessage>, String> {
        let map = &self.spec_design_sessions;
        if let Some(tx) = map
            .lock()
            .map(|g| g.get(project_name).cloned())
            .unwrap_or(None)
        {
            return Ok(tx);
        }

        let llm: crate::subsystems::project::spec_design::LlmCall = {
            let llm_tx = self.llm_tx.clone();
            Box::new(move |prompt: String| {
                let llm_tx = llm_tx.clone();
                Box::pin(async move {
                    let (t, r) = tokio::sync::oneshot::channel();
                    if llm_tx
                        .send(crate::actors::LlmMessage::Complete {
                            prompt,
                            // Free-form conversion — prose output, NOT structured
                            // JSON. The Planning role forces json_object mode, which
                            // DeepSeek rejects (400) for non-JSON prompts.
                            role: spire_core::subsystems::llm::llm::LlmModelRole::Freeform,
                            reply_to: t,
                        })
                        .await
                        .is_err()
                    {
                        return Err("LLM actor unavailable".to_string());
                    }
                    match r.await {
                        Ok(Ok(text)) => Ok(text),
                        Ok(Err(e)) => Err(format!("LLM error: {e}")),
                        Err(e) => Err(format!("LLM reply lost: {e}")),
                    }
                })
            })
        };

        let mut actor = crate::subsystems::project::spec_design::SpecDesignActor::new(llm);
        actor.set_memory_graph(self.memory_graph_tx.clone());
        let (tx, rx) = tokio::sync::mpsc::channel(16);
        let _handle = spire_core::actors::Actor::spawn(actor, rx);
        if let Ok(mut g) = map.lock() {
            g.insert(project_name.to_string(), tx.clone());
        }
        Ok(tx)
    }

    fn spec_design_project(&self, params: &serde_json::Value) -> Result<String, serde_json::Value> {
        params
            .get("projectName")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.to_string())
            .ok_or_else(|| serde_json::json!({ "error": "missing 'projectName'" }))
    }

    async fn handle_spec_design_start(&self, params: &serde_json::Value) -> serde_json::Value {
        let project_name = match self.spec_design_project(params) {
            Ok(n) => n,
            Err(e) => return e,
        };
        let goal = params
            .get("goal")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let reset = params
            .get("reset")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let tx = match self.spec_design_tx(&project_name).await {
            Ok(tx) => tx,
            Err(e) => return serde_json::json!({ "error": e }),
        };
        let (t, r) = tokio::sync::oneshot::channel();
        let _ = tx
            .send(SpecDesignMessage::Start {
                project_name,
                goal,
                reset,
                reply_to: t,
            })
            .await;
        match r.await {
            Ok(Ok(state)) => serde_json::to_value(state)
                .unwrap_or_else(|_| serde_json::json!({ "error": "serialize state" })),
            Ok(Err(e)) => serde_json::json!({ "error": e }),
            Err(e) => serde_json::json!({ "error": format!("lost: {e}") }),
        }
    }

    async fn handle_spec_design_convert(&self, params: &serde_json::Value) -> serde_json::Value {
        let project_name = match self.spec_design_project(params) {
            Ok(n) => n,
            Err(e) => return e,
        };
        let spec_text = params
            .get("spec_text")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let tx = match self.spec_design_tx(&project_name).await {
            Ok(tx) => tx,
            Err(e) => return serde_json::json!({ "error": e }),
        };
        let (t, r) = tokio::sync::oneshot::channel();
        let _ = tx
            .send(SpecDesignMessage::Convert {
                spec_text,
                reply_to: t,
            })
            .await;
        match r.await {
            Ok(Ok(outcome)) => serde_json::to_value(outcome)
                .unwrap_or_else(|_| serde_json::json!({ "error": "serialize outcome" })),
            Ok(Err(e)) => serde_json::json!({ "error": e }),
            Err(e) => serde_json::json!({ "error": format!("lost: {e}") }),
        }
    }

    async fn handle_spec_design_accept(&self, params: &serde_json::Value) -> serde_json::Value {
        let project_name = match self.spec_design_project(params) {
            Ok(n) => n,
            Err(e) => return e,
        };
        let tx = match self.spec_design_tx(&project_name).await {
            Ok(tx) => tx,
            Err(e) => return serde_json::json!({ "error": e }),
        };
        let (t, r) = tokio::sync::oneshot::channel();
        let _ = tx.send(SpecDesignMessage::Accept { reply_to: t }).await;
        match r.await {
            Ok(Ok(spec)) => serde_json::to_value(spec)
                .unwrap_or_else(|_| serde_json::json!({ "error": "serialize spec" })),
            Ok(Err(e)) => serde_json::json!({ "error": e }),
            Err(e) => serde_json::json!({ "error": format!("lost: {e}") }),
        }
    }

    async fn handle_spec_design_reopen(&self, params: &serde_json::Value) -> serde_json::Value {
        let project_name = match self.spec_design_project(params) {
            Ok(n) => n,
            Err(e) => return e,
        };
        let tx = match self.spec_design_tx(&project_name).await {
            Ok(tx) => tx,
            Err(e) => return serde_json::json!({ "error": e }),
        };
        let (t, r) = tokio::sync::oneshot::channel();
        let _ = tx.send(SpecDesignMessage::Reopen { reply_to: t }).await;
        match r.await {
            Ok(Ok(state)) => serde_json::to_value(state)
                .unwrap_or_else(|_| serde_json::json!({ "error": "serialize state" })),
            Ok(Err(e)) => serde_json::json!({ "error": e }),
            Err(e) => serde_json::json!({ "error": format!("lost: {e}") }),
        }
    }

    async fn handle_spec_design_state(&self, params: &serde_json::Value) -> serde_json::Value {
        let project_name = match self.spec_design_project(params) {
            Ok(n) => n,
            Err(e) => return e,
        };
        let tx = match self.spec_design_tx(&project_name).await {
            Ok(tx) => tx,
            Err(e) => return serde_json::json!({ "error": e }),
        };
        let (t, r) = tokio::sync::oneshot::channel();
        let _ = tx.send(SpecDesignMessage::GetState { reply_to: t }).await;
        match r.await {
            Ok(state) => serde_json::to_value(state)
                .unwrap_or_else(|_| serde_json::json!({ "error": "serialize state" })),
            Err(e) => serde_json::json!({ "error": format!("lost: {e}") }),
        }
    }
}

/// The `platforms/list` payload: every registered platform, plus the one fact a UI cannot derive
/// without re-implementing a rule.
///
/// `embedded` is `Platform::is_embedded()` **sent** rather than recomputed by the client: the rule
/// is `os`, which is what the build itself keys on, and a second copy of it in another language
/// could only ever disagree with the first. The create-project wizard filters its platform list on
/// this flag, so an embedded project can never be offered a Linux cross-target.
#[derive(serde::Serialize)]
struct PlatformListing<'a> {
    #[serde(flatten)]
    platform: &'a crate::platform::Platform,
    embedded: bool,
    /// Board or chip. Sent for the same reason `embedded` is: the rule is `os`, and
    /// a second copy of it in the client could only ever disagree with this one.
    kind: crate::platform::PlatformKind,
}

/// One entry of the `platforms/config` payload: the typed platform — the **same structure**
/// `platforms/list` sends, so the client decodes it with the model it already has — plus everything
/// the graph holds about it, read from its edges (`realizes` / `provides` / `carries` / `pins`,
/// each value included).
#[derive(serde::Serialize)]
struct PlatformConfig<'a> {
    #[serde(flatten)]
    platform: &'a crate::platform::Platform,
    embedded: bool,
    kind: crate::platform::PlatformKind,
    capability_blocks: serde_json::Value,
}

fn platforms_listing(platforms: Vec<crate::platform::Platform>) -> serde_json::Value {
    let listing: Vec<PlatformListing> = platforms
        .iter()
        .map(|platform| PlatformListing {
            platform,
            embedded: platform.is_embedded(),
            kind: platform.kind(),
        })
        .collect();
    serde_json::to_value(listing).unwrap_or(serde_json::json!([]))
}

// MARK: - Activity-log text helpers

/// `text`, cut to `max` characters and marked with an ellipsis. An activity line is one row in a
/// pane, not a transcript — the unclipped text is in the trace.
fn clip(text: &str, max: usize) -> String {
    if max == 0 {
        return String::new();
    }
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max - 1).collect();
    out.push('…');
    out
}

/// How long something took, in the form a person reads at a glance.
fn elapsed_label(start: std::time::Instant) -> String {
    let secs = start.elapsed().as_secs_f64();
    if secs < 60.0 {
        return format!("{secs:.1} s");
    }
    let whole = secs as u64;
    format!("{}m {:02}s", whole / 60, whole % 60)
}

/// A path as the activity log names it: the last two components.
///
/// `components/sht20/include/sht20.h` is recognizable in a narrow pane; the absolute path that
/// carries it is not, and the full path travels in the event's `file` field for whoever needs it.
fn path_label(path: &str) -> String {
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    if parts.len() <= 2 {
        return path.to_string();
    }
    parts[parts.len() - 2..].join("/")
}

/// A prompt in one log line: whitespace collapsed, then cut. Enough to recognize the request; the
/// whole prompt belongs in the trace, not in a scrolling pane.
fn short_for_log(text: &str, max: usize) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    clip(&collapsed, max)
}

/// The few lines of a build or test output that name a failure — the ones a person would pick out
/// of the terminal themselves. Bounded, because that output is not.
fn failure_lines(output: &str, max: usize) -> Vec<String> {
    output
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .filter(|line| {
            let lower = line.to_lowercase();
            lower.contains("error")
                || lower.contains("fail")
                || lower.contains("assert")
                || lower.contains("undefined symbol")
        })
        .take(max)
        .map(|line| clip(line, 200))
        .collect()
}

#[cfg(test)]
mod activity_log_tests {
    use super::*;

    #[test]
    fn a_line_is_cut_at_the_pane_width_not_the_byte_width() {
        assert_eq!(clip("short", 20), "short");
        let cut = clip("ünïcödé is still characters", 10);
        assert_eq!(cut.chars().count(), 10);
        assert!(cut.ends_with('…'));
    }

    #[test]
    fn a_deep_path_is_named_by_its_last_two_parts() {
        assert_eq!(
            path_label("/Users/x/idf/components/sht20/include/sht20.h"),
            "include/sht20.h"
        );
        assert_eq!(path_label("main.c"), "main.c");
        assert_eq!(path_label("src/main.c"), "src/main.c");
    }

    #[test]
    fn a_prompt_becomes_one_line() {
        assert_eq!(
            short_for_log("  report\n the temperature\tin °C  ", 80),
            "report the temperature in °C"
        );
        assert_eq!(short_for_log("abcdefghij", 5), "abcd…");
    }

    #[test]
    fn only_the_lines_that_name_a_failure_survive() {
        let output = "\
[ 50%] Building CXX object CMakeFiles/sht20.dir/sht20.cpp.o
/…/sht20.cpp:12:3: error: use of undeclared identifier 'x'
Undefined symbols for architecture arm64
[100%] Built target sht20";
        let lines = failure_lines(output, 5);
        assert_eq!(lines.len(), 2, "progress lines are not failures: {lines:?}");
        assert!(lines[0].contains("error:"));
        assert!(lines[1].contains("Undefined symbols"));
        assert_eq!(failure_lines(output, 1).len(), 1, "the cap is honoured");
    }
}

#[cfg(test)]
mod platform_listing_tests {
    use super::*;

    /// A platform entry carrying only what the listing reads.
    fn platform(id: &str, os: &str) -> crate::platform::Platform {
        crate::platform::Platform {
            id: id.to_string(),
            name: id.to_string(),
            os: os.to_string(),
            architecture: crate::platform::PlatformArchitecture {
                cpu_family: "x".into(),
                cpu: "x".into(),
                endian: "little".into(),
                target_triple: "x".into(),
                march: None,
            },
            toolchain: Default::default(),
            sysroot: Default::default(),
            device: None,
            family: Some("x".into()),
            chip: None,
            bsp: None,
            image: None,
            library_hints: Some(vec![crate::platform::LibraryHint {
                text: "the board's own notes".into(),
                source: None,
                confirmed: false,
            }]),
            provenance: None,
            blocks: None,
        }
    }

    /// The grouping axis travels with the listing, so the screen can section by it
    /// instead of re-deriving `os`'s rule in Swift.
    #[test]
    fn the_listing_names_boards_and_chips() {
        let mut board = platform("rpi5", "linux");
        board.chip = Some("broadcom-bcm2712".into());
        let out = platforms_listing(vec![platform("esp32c6", "esp-idf"), board]);
        let entries = out.as_array().expect("an array");
        let kind_of = |id: &str| {
            entries
                .iter()
                .find(|p| p.get("id").and_then(|v| v.as_str()) == Some(id))
                .and_then(|p| p.get("kind"))
                .and_then(|v| v.as_str())
                .map(str::to_string)
        };

        assert_eq!(kind_of("esp32c6"), Some("chip".to_string()));
        assert_eq!(kind_of("rpi5"), Some("board".to_string()));
    }

    /// A board that declares `chip:` is a board **even though it is embedded**. Before this,
    /// `is_embedded()` decided, so every bare-metal board was filed under chips — a rule that
    /// only held while the entries were silicon and their ids named vendors, not boards.
    #[test]
    fn a_board_that_declares_its_chip_is_listed_as_a_board() {
        let mut board = platform("m5stack-core-s3", "esp-idf");
        board.chip = Some("esp32s3".into());

        let mut linux = platform("rpi5", "linux");
        linux.chip = Some("broadcom-bcm2712".into());
        let out = platforms_listing(vec![board, platform("esp32s3", "esp-idf"), linux]);
        let entries = out.as_array().expect("an array");
        let kind_of = |id: &str| {
            entries
                .iter()
                .find(|p| p.get("id").and_then(|v| v.as_str()) == Some(id))
                .and_then(|p| p.get("kind"))
                .and_then(|v| v.as_str())
                .map(str::to_string)
        };

        assert_eq!(kind_of("m5stack-core-s3"), Some("board".to_string()));
        assert_eq!(
            kind_of("esp32s3"),
            Some("chip".to_string()),
            "silicon stays silicon"
        );
        assert_eq!(kind_of("rpi5"), Some("board".to_string()));
    }

    /// The flag the wizard filters on is in the payload, and the rest of the platform travels with
    /// it — the UI reads the rule from here rather than keeping its own copy.
    #[test]
    fn the_listing_marks_which_platforms_a_firmware_project_can_target() {
        let out = platforms_listing(vec![
            platform("esp32c6", "esp-idf"),
            platform("rpi5", "linux"),
        ]);

        let boards = out.as_array().expect("an array");
        assert_eq!(boards.len(), 2, "{out}");
        assert_eq!(boards[0]["embedded"], serde_json::json!(true), "{out}");
        assert_eq!(
            boards[0]["os"], "esp-idf",
            "the whole platform travels: {out}"
        );
        assert_eq!(
            boards[0]["library_hints"][0]["text"], "the board's own notes",
            "including the hints the wizard shows while a board is chosen: {out}"
        );
        assert_eq!(
            boards[1]["embedded"],
            serde_json::json!(false),
            "a Linux cross-target is not a board a firmware project can target: {out}"
        );
    }
}

#[cfg(test)]
mod fix_loop_tests {
    use super::*;

    /// The fix prompt carries the test's own words. A paraphrase would lose the assertion, the file
    /// and the line — the three things a fix needs — so the output is passed through verbatim aside
    /// from the bounded tail.
    #[test]
    fn the_fix_prompt_quotes_the_board_and_bounds_the_tail() {
        let short = "FAILED: trap_blink\n  expected 3 blinks, saw 2\n  at tests/led.rs:41";
        let prompt = CoordinatorActor::fix_prompt(short, None);
        assert!(prompt.contains(short), "{prompt}");
        assert!(
            prompt.contains("do not weaken or delete the test"),
            "the rule that keeps a fix from being a deletion: {prompt}"
        );
        assert!(!prompt.contains("earlier lines omitted"), "{prompt}");

        // A noisy run keeps its *end* — where a test run says what failed — and says what it cut.
        let long: String = (0..200)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let prompt = CoordinatorActor::fix_prompt(&long, None);
        assert!(prompt.contains("earlier lines omitted"), "{prompt}");
        assert!(
            prompt.contains("line 199"),
            "the tail is what matters: {prompt}"
        );
        assert!(!prompt.contains("line 10\n"), "not the whole run: {prompt}");

        // The caller's context is optional and, when present, is labelled rather than spliced in.
        let with_context =
            CoordinatorActor::fix_prompt(short, Some("  a blink test for the rpi5  "));
        assert!(
            with_context.contains("What this project is: a blink test for the rpi5"),
            "{with_context}"
        );
        assert!(
            !CoordinatorActor::fix_prompt(short, Some("   ")).contains("What this project is"),
            "blank context is not context"
        );
    }

    /// The loop refuses a tree it could not roll back, and says how to get one.
    #[tokio::test]
    async fn the_loop_refuses_a_project_git_cannot_roll_back() {
        let tmp = tempfile::tempdir().expect("temp dir");
        let err = CoordinatorActor::require_git_repo(tmp.path())
            .await
            .expect_err("a bare directory is not revertible");
        assert!(err.contains("not a git repository"), "{err}");
        assert!(err.contains("git init"), "the reason names the fix: {err}");

        let status = tokio::process::Command::new("git")
            .current_dir(tmp.path())
            .args(["init", "-q"])
            .status()
            .await
            .expect("git is available");
        assert!(status.success());
        assert!(
            CoordinatorActor::require_git_repo(tmp.path()).await.is_ok(),
            "an initialised repository is enough — the loop does not require a commit"
        );
    }

    /// What the loop reports as changed, so a user can revert it by hand.
    #[tokio::test]
    async fn changed_files_come_from_git_and_an_unreadable_tree_is_simply_empty() {
        let tmp = tempfile::tempdir().expect("temp dir");
        assert!(
            CoordinatorActor::git_changed_files(tmp.path()).await == (Vec::new(), Vec::new()),
            "no repository, nothing to report — and that is not an error"
        );

        tokio::process::Command::new("git")
            .current_dir(tmp.path())
            .args(["init", "-q"])
            .status()
            .await
            .expect("git init");
        // A fix can modify a file *or* create one, and the two are undone differently — which is
        // why both lists exist. `git diff` alone would call the second case "nothing changed".
        tokio::fs::write(tmp.path().join("touched.rs"), "fn main() {}\n")
            .await
            .expect("write");
        tokio::fs::write(tmp.path().join("tracked.rs"), "fn main() {}\n")
            .await
            .expect("write");
        for args in [
            vec!["add", "tracked.rs"],
            vec![
                "-c",
                "user.email=t@t",
                "-c",
                "user.name=t",
                "commit",
                "-qm",
                "baseline",
            ],
        ] {
            assert!(
                tokio::process::Command::new("git")
                    .current_dir(tmp.path())
                    .args(&args)
                    .status()
                    .await
                    .expect("git")
                    .success(),
                "{args:?}"
            );
        }
        tokio::fs::write(tmp.path().join("tracked.rs"), "fn main() { /* fixed */ }\n")
            .await
            .expect("write");

        let (modified, created) = CoordinatorActor::git_changed_files(tmp.path()).await;
        assert_eq!(modified, vec!["tracked.rs".to_string()], "an edited file");
        assert_eq!(
            created,
            vec!["touched.rs".to_string()],
            "a file the fix created — invisible to `git diff`"
        );
    }
}

#[cfg(test)]
mod composition_params_tests {
    use super::*;

    /// A decomposition handed to a **creation** request is checked, not trusted.
    ///
    /// The wizard hands back whatever was reviewed — and possibly edited — so the same six rules a
    /// composition is held to are run again here. It matters because the project *writes the spec
    /// down*: a tree carrying `SPIRE.application.json` is a tree claiming that composition, so a
    /// project scaffolded from one that does not hold together carries the lie in its own files.
    #[test]
    fn a_decomposition_that_does_not_hold_together_is_refused_with_its_problems() {
        use crate::build::application_spec::{examples, parse_spec};

        // Nothing asked: the ordinary case for a project made without a stated design.
        assert_eq!(
            CoordinatorActor::params_application(&serde_json::json!({})),
            Ok(None)
        );

        // The worked example is taken as it stands.
        let spec = parse_spec(examples::PM25_METER).expect("the worked example parses");
        assert_eq!(
            CoordinatorActor::params_application(&serde_json::json!({ "application": spec })),
            Ok(Some(spec))
        );

        // One edited into nonsense is refused by name, and the refusal says which rule broke.
        let broken = serde_json::json!({
            "application": {
                "framework": "actors",
                "board": { "chip": "esp32s3", "bsp": "m5stack_core_s3" },
                "units": [ { "id": "sampler", "kind": "stage" } ],
            }
        });
        let error = CoordinatorActor::params_application(&broken)
            .expect_err("a decomposition with a hole in it is refused");
        assert!(
            error.contains("is not a decomposition that holds together"),
            "{error}"
        );
        assert!(
            error.contains("stage"),
            "and it says what is wrong: {error}"
        );

        // And something that is not a spec at all says so rather than being half-read.
        let error = CoordinatorActor::params_application(&serde_json::json!({
            "application": { "framework": "actors" }
        }))
        .expect_err("a spec with no units is not a spec");
        assert!(error.contains("`application`"), "{error}");
    }

    /// **A composition handed in is answered with the door it came through**, because that door is the
    /// one thing about a design a spec cannot say: nothing in a composition records who wrote it. The
    /// scaffold records the decision, so the door travels with the spec to reach it.
    #[test]
    fn a_design_answer_names_the_door_it_came_through() {
        // A composition a person wrote is read through `createProject/ParseComposition`, and the answer
        // says so — in the same structure the wizard's review step already handles.
        let answer =
            CoordinatorActor::handle_create_project_parse_composition(&serde_json::json!({
                "text": crate::build::application_spec::examples::PM25_METER,
            }));
        assert_eq!(
            answer["source"],
            DesignSource::CompositionFile.as_str(),
            "the door is named: {answer}"
        );
        assert!(answer.get("spec").is_some(), "and the design comes with it");
        assert!(answer.get("marker").is_some());
        // **And the board's answer.** The worked example names `m5stack-core-s3`, so the two sensors
        // on its Grove port are resolved to that port's pins — the wiring a reviewer checks against
        // the schematic rather than assuming. Guarded on `board_resolved`: the catalogue is a fact
        // about the machine this runs on, and the resolution itself is pinned by
        // `board_compat`'s own tests, which write the board they test against.
        assert_eq!(answer["board"], "m5stack-core-s3", "{answer}");
        let wiring = answer["wiring"]
            .as_array()
            .unwrap_or_else(|| panic!("the board's wiring comes with the design: {answer}"));
        if answer["board_resolved"] == serde_json::json!(true) {
            assert!(
                wiring
                    .iter()
                    .any(|entry| entry["resource"] == "sps30" && entry["bus"] == "grove.a"),
                "{answer}"
            );
        }
    }

    /// `designSource` is read, refused **by name** when it is not one, and absent means absent.
    #[test]
    fn the_door_a_scaffold_is_handed_is_read_or_refused_by_name() {
        // A caller that says nothing is not given a default door: the composition is stored and no
        // decision is recorded, which is the honest answer for a request that declined to make one.
        assert_eq!(
            CoordinatorActor::params_design_source(&serde_json::json!({})),
            Ok(None)
        );
        assert_eq!(
            CoordinatorActor::params_design_source(&serde_json::json!({ "designSource": "   " })),
            Ok(None),
            "an empty field is nothing said, not a name"
        );

        // Every name the record can hold reads back as itself — two of them are names a graph written
        // while the design form existed may carry, and a caller handing one back is believed.
        for (name, source) in [
            ("answers", DesignSource::Answers),
            ("composition_file", DesignSource::CompositionFile),
            ("model", DesignSource::Model),
        ] {
            assert_eq!(
                CoordinatorActor::params_design_source(
                    &serde_json::json!({ "designSource": name })
                ),
                Ok(Some(source)),
                "`{name}` is a door"
            );
        }

        // A name nobody knows is refused rather than dropped: what the scaffold records as the decision
        // behind the composition would otherwise be nothing at all, while looking like a run that had.
        let err = CoordinatorActor::params_design_source(
            &serde_json::json!({ "designSource": "answer" }),
        )
        .expect_err("a name that is not a door is refused");
        assert!(
            err.contains("designSource"),
            "the refusal names the field: {err}"
        );
        assert!(err.contains("answer"), "…and what it was given: {err}");
    }
}

#[cfg(test)]
mod verify_application_tests {
    use super::*;

    /// The composition gate, in the structure it answers in: a tree written without the framework is refused
    /// **by name**, and what the gate cannot look at it does not bless — a gate that passes when it could
    /// not look is worse than no gate.
    #[test]
    fn a_flat_tree_is_refused_by_name_and_a_request_that_cannot_be_looked_at_is_an_error() {
        use crate::build::application_spec::{examples, parse_spec};

        let root = tempfile::tempdir().expect("a temp dir");
        let main = root.path().join("main");
        std::fs::create_dir_all(&main).unwrap();

        // One poll loop and none of the design's composition: the framework's absence is the gap.
        std::fs::write(
            main.join("main.cpp"),
            "void app_main() { while (true) {} }\n",
        )
        .unwrap();
        let (checked, design, gaps) =
            CoordinatorActor::verify_application_against(&serde_json::json!({
                "rootDir": root.path().to_string_lossy(),
                "application": parse_spec(examples::PM25_METER).expect("the worked example parses"),
            }))
            .expect("the check runs");
        assert_eq!(
            checked.as_path(),
            root.path(),
            "the root it checked comes back with the gaps"
        );
        assert_eq!(
            design,
            parse_spec(examples::PM25_METER).expect("the worked example parses"),
            "and so does the design it checked against, which is what the freshness is asked about"
        );
        assert_eq!(
            gaps.len(),
            1,
            "the framework, and nothing else: no component of the design was re-declared here: {gaps:?}"
        );
        assert!(
            // The framework is named as one backticked run — `spire::Actor / spire::Scheduler /
            // spire::Registry` — so this asserts the opening of it, closing backtick and all.
            gaps[0].contains("uses no `spire::Actor"),
            "the one gap names the framework's absence: {gaps:?}"
        );

        // And the three requests that cannot be answered are errors, not passes.
        assert!(
            CoordinatorActor::verify_application_against(&serde_json::json!({})).unwrap_err()
                ["error"]
                .is_string(),
            "no design, no tree: an error"
        );
        assert!(
            CoordinatorActor::verify_application_against(&serde_json::json!({
                "rootDir": "",
                "application": parse_spec(examples::PM25_METER).unwrap(),
            }))
            .unwrap_err()["error"]
                .is_string(),
            "a design with no tree to check it against: an error"
        );
        assert!(
            CoordinatorActor::verify_application_against(&serde_json::json!({
                "rootDir": root.path().to_string_lossy(),
                "application": { "framework": "actors" },
            }))
            .unwrap_err()["error"]
                .is_string(),
            "something that is not a spec: an error, never a pass"
        );
    }

    /// **A bus nobody opened is a gap in the pass**, not something a build finds later: the placeholder
    /// handle compiles and starts the application, so a tree can be exactly the design that was reviewed
    /// and still not be wired to anything.
    #[test]
    fn a_main_that_never_opened_its_bus_is_a_gap_beside_the_compositions() {
        use crate::build::application_spec::{examples, parse_spec};

        let spec = parse_spec(examples::PM25_METER).expect("the worked example parses");
        let root = tempfile::tempdir().expect("a temp dir");
        let main = root.path().join("main");
        std::fs::create_dir_all(&main).unwrap();
        // The framework's idiom is there — so the composition gate has nothing to say — and the bus is
        // the `TODO` a fill left behind.
        std::fs::write(
            main.join("main.cpp"),
            "#include <actor.hpp>\n\
             class Sampler : public spire::Actor<Tick> {\n\
              public:\n\
               void on_message(const Tick &tick) override {}\n\
             };\n\
             namespace {\n\
             sps30::BusHandle sps30_handle{};  // TODO: open the i2c bus\n\
             }\n",
        )
        .unwrap();
        std::fs::write(
            root.path()
                .join(crate::build::idf_projects::COMPOSITION_FILE),
            crate::build::idf_projects::render_composition(&spec).unwrap(),
        )
        .unwrap();

        let (_, _, gaps) = CoordinatorActor::verify_application_against(&serde_json::json!({
            "rootDir": root.path().to_string_lossy(),
        }))
        .expect("the check runs against the file");
        assert_eq!(gaps.len(), 1, "the bus, and nothing else: {gaps:?}");
        assert!(
            gaps[0].contains("main/main.cpp:7") && gaps[0].contains("`sps30_handle`"),
            "the placeholder is named where it is: {gaps:?}"
        );
        assert!(
            !gaps[0].contains("uses no `spire::Actor"),
            "the framework is there, in its idiom: {gaps:?}"
        );

        // Opened instead of declared, and the pass is quiet: `ok` is the tree's, and the tree is wired.
        std::fs::write(
            main.join("main.cpp"),
            "#include <actor.hpp>\n\
             class Sampler : public spire::Actor<Tick> {\n\
              public:\n\
               void on_message(const Tick &tick) override {}\n\
             };\n\
             namespace {\n\
             const sps30::BusHandle sps30_handle = open_i2c_bus();\n\
             }\n",
        )
        .unwrap();
        let (_, _, gaps) = CoordinatorActor::verify_application_against(&serde_json::json!({
            "rootDir": root.path().to_string_lossy(),
        }))
        .expect("the check runs again");
        assert!(gaps.is_empty(), "{gaps:?}");
    }
    /// **A `spawn` whose arguments were rewritten is a gap in the pass.** The wiring is the scaffold's
    /// transcription of the design, so a line that no longer matches the header beside it is a build
    /// failure — one the compiler reports as a type, on a template argument, and this reports as the file
    /// and the line a person has to edit.
    #[test]
    fn a_spawn_whose_arguments_were_rewritten_is_a_gap() {
        use crate::build::application_spec::{examples, parse_spec};
        use crate::build::idf_projects::application_scaffold;

        let spec = parse_spec(examples::PM25_METER).expect("the worked example parses");
        let out = application_scaffold("pm25-meter", &[], "../sensors", Some(&spec))
            .expect("the application scaffolds");
        let root = tempfile::tempdir().expect("a temp dir");
        for file in &out.files {
            let path = root.path().join(&file.path);
            std::fs::create_dir_all(path.parent().expect("every scaffold file has a parent"))
                .unwrap();
            std::fs::write(&path, &file.content).unwrap();
        }
        // The scaffolded tree passes on its own …
        let (_, _, gaps) = CoordinatorActor::verify_application_against(&serde_json::json!({
            "rootDir": root.path().to_string_lossy(),
            "application": spec,
        }))
        .expect("the check runs");
        assert!(gaps.is_empty(), "the scaffold's own wiring: {gaps:?}");

        // … and one rewritten line is the one gap: `touch` sends to `view` and `sampler`, and its header
        // declares them in that order.
        let main = root.path().join(&out.source_file);
        let written = std::fs::read_to_string(&main).unwrap();
        let swapped = written.replace(", view, sampler);", ", sampler, view);");
        assert_ne!(
            swapped, written,
            "the rewritten line is in the tree:\n{written}"
        );
        std::fs::write(&main, &swapped).unwrap();

        let (_, _, gaps) = CoordinatorActor::verify_application_against(&serde_json::json!({
            "rootDir": root.path().to_string_lossy(),
            "application": spec,
        }))
        .expect("the check runs again");
        assert_eq!(
            gaps.len(),
            1,
            "the rewritten spawn, and nothing else: {gaps:?}"
        );
        assert!(
            gaps[0].contains("main/main.cpp:") && gaps[0].contains("`touch::Touch`"),
            "the line and the constructor it no longer matches: {gaps:?}"
        );
        assert!(
            gaps[0].contains("passes (`sampler`, `view`)")
                && gaps[0].contains("takes (`view`, `sampler`)"),
            "both lists, so the repair is the order rather than a type: {gaps:?}"
        );
    }

    /// **The handle a fill invented**, in the answer the caller reads. A `published` component is a
    /// managed dependency — no `<id>.hpp`, no `BusHandle` — so `radio::BusHandle` is a type no bus could
    /// open, and the sentence has to say that rather than claim the scaffold left a placeholder behind.
    /// The live `sen66-reader` fill wrote exactly this beside a real seam, so the two have to be told
    /// apart in one pass.
    #[test]
    fn a_bus_handle_for_a_published_component_is_a_gap_and_not_an_unopened_seam() {
        let root = tempfile::tempdir().expect("a temp dir");
        let main = root.path().join("main");
        std::fs::create_dir_all(&main).unwrap();
        // The framework's idiom is there, so the composition gate has nothing to say; the radio is a
        // `published` component, so the only thing wrong is the handle the fill invented for it.
        std::fs::write(
            main.join("main.cpp"),
            "#include <actor.hpp>\n\
             namespace {\n\
             radio::BusHandle radio_handle{};\n\
             }\n",
        )
        .unwrap();
        std::fs::write(
            root.path()
                .join(crate::build::idf_projects::COMPOSITION_FILE),
            r#"framework: actors
board:
  board: waveshare-esp32-p4-wifi6
  chip: esp32p4
  bsp: waveshare/esp32_p4_platform
  hal: bsp
resources:
  - name: radio
    roles:
      - radio.bluetooth
    via: published
    bus: sdio
units:
  - id: radio
    kind: component
    role: driver
    source: published
    registry: espressif/esp_hosted
    provides: the radio
    bus: sdio
  - id: hub
    kind: actor
    message: HubInbox
    state: the link
    uses:
      - radio
    sends_to:
      - view
  - id: view
    kind: actor
    message: Report
    state: the screen
wiring:
  - hub -> view
"#,
        )
        .unwrap();

        let (_, _, gaps) = CoordinatorActor::verify_application_against(&serde_json::json!({
            "rootDir": root.path().to_string_lossy(),
        }))
        .expect("the check runs against the file");
        assert_eq!(
            gaps.len(),
            1,
            "the invented handle, and nothing else: {gaps:?}"
        );
        assert!(
            gaps[0].contains("main/main.cpp:3") && gaps[0].contains("`radio::radio_handle`"),
            "the invented handle is named where it is: {gaps:?}"
        );
        assert!(
            gaps[0].contains("published component (`espressif/esp_hosted`)"),
            "and the component it was invented for: {gaps:?}"
        );
        assert!(
            !gaps[0].contains("value-initialised") && !gaps[0].contains("Open the bus"),
            "it is not the scaffold's placeholder, and there is no bus to open: {gaps:?}"
        );
    }

    /// **One answer, two questions, and the second never moves the first.** `ok` is about the *tree* and
    /// it is what asks a caller to act; a stale or absent decision is a fact about the project's history.
    /// A design that was accepted and then edited by hand leaves the tree exactly as correct as it was — so
    /// `ok` stays what the structural check made it, and what a reader gets is `freshness` beside it.
    #[test]
    fn a_decision_that_moved_on_is_reported_beside_ok_and_never_in_it() {
        let stale = freshness_json(&DesignFreshness::Stale {
            recorded: "0123456789abcdef".to_string(),
            current: "fedcba9876543210".to_string(),
        });
        assert_eq!(stale["state"], serde_json::json!("stale"));
        assert_eq!(stale["recorded"], serde_json::json!("0123456789abcdef"));
        assert_eq!(stale["current"], serde_json::json!("fedcba9876543210"));

        let answer = CoordinatorActor::verify_application_answer(
            &["the composition never mentions `spire::Actor`".to_string()],
            stale.clone(),
        );
        assert_eq!(answer["ok"], serde_json::json!(false), "{answer}");
        assert_eq!(
            answer["freshness"], stale,
            "the decision is carried as it read: {answer}"
        );

        // The composition landed and the decision no longer applies: **a pass all the same.** Editing the
        // composition is the supported way to change a design, so a tree carrying the edited one is not a
        // tree with a gap in it.
        let answer = CoordinatorActor::verify_application_answer(&[], stale);
        assert_eq!(answer["ok"], serde_json::json!(true), "{answer}");
        assert_eq!(answer["gaps"], serde_json::json!([]), "{answer}");

        // And the two states that are not a verdict on a design: nobody decided it, and a reader that
        // could not ask at all (which is not a `DesignFreshness` variant — see `design_freshness`).
        assert_eq!(
            freshness_json(&DesignFreshness::Absent)["state"],
            serde_json::json!("absent"),
            "asked, and nobody has decided, which is not the same as stale"
        );
        assert_eq!(
            freshness_json(&DesignFreshness::Current)["state"],
            serde_json::json!("current")
        );
    }

    /// **The design can be the tree's, not the caller's.** A project can be designed entirely in its own
    /// `composition.spire` with nobody left holding the reviewed form — and a pass that insisted on being
    /// handed one would refuse to run on the application that states its design best.
    #[test]
    fn a_pass_runs_against_the_composition_the_tree_carries() {
        use crate::build::application_spec::{examples, parse_spec};

        let spec = parse_spec(examples::PM25_METER).expect("the worked example parses");
        let root = tempfile::tempdir().expect("a temp dir");
        let main = root.path().join("main");
        std::fs::create_dir_all(&main).unwrap();
        std::fs::write(
            main.join("main.cpp"),
            "void app_main() { while (true) {} }\n",
        )
        .unwrap();
        std::fs::write(
            root.path()
                .join(crate::build::idf_projects::COMPOSITION_FILE),
            crate::build::idf_projects::render_composition(&spec).unwrap(),
        )
        .unwrap();

        // No `application` in the request at all: the file is what there is to check against, and the
        // flat tree is still refused against it — by the framework the file states, not by luck.
        let (checked, design, gaps) =
            CoordinatorActor::verify_application_against(&serde_json::json!({
                "rootDir": root.path().to_string_lossy(),
            }))
            .expect("the check runs against the file");
        assert_eq!(
            checked.as_path(),
            root.path(),
            "the root it checked comes back with the gaps"
        );
        assert_eq!(
            design, spec,
            "and the design that comes back is the one the tree's own file states"
        );
        assert!(
            // As above: the framework names are one backticked run, so the opening is what is asserted.
            gaps.iter().any(|gap| gap.contains("uses no `spire::Actor")),
            "the gap is the one the composition's framework decides: {gaps:?}"
        );

        // And the manifest pass reads the same file: this `main/` reaches for no board support, so the
        // board's BSP is dropped — a decision the composition's own pins made, not a request field.
        let reply = CoordinatorActor::finalize_manifest(&serde_json::json!({
            "rootDir": root.path().to_string_lossy(),
        }));
        assert_eq!(reply["ok"], serde_json::json!(true), "{reply}");
        assert_eq!(
            reply["dependencies"],
            serde_json::json!([]),
            "nothing is pinned by `void app_main() {{}}`: {reply}"
        );

        // A tree that carries neither a composition nor a record still refuses, by name: a pass run
        // against no design is a pass that would bless nothing in particular.
        let empty = tempfile::tempdir().expect("a temp dir");
        let reply = CoordinatorActor::finalize_manifest(&serde_json::json!({
            "rootDir": empty.path().to_string_lossy(),
        }));
        assert!(
            reply["error"]
                .as_str()
                .expect("an error is a sentence")
                .contains("createProject/FinalizeManifest"),
            "the refusal names the call that cannot be answered: {reply}"
        );
    }

    /// **A pass is not run against a design the tree does not carry.** The copy a caller is still holding
    /// is a fallback for a tree that states nothing, and where the two disagree the **tree** decides —
    /// the rule the legs that write a tree obey too (`idf_projects::design_in_force`).
    ///
    /// The failure this closes is the write-side one in the other tense: a caller that redesigned in the
    /// wizard and has not applied it to the file would otherwise be told its project is fine, because the
    /// pass checked the project against the design the caller holds rather than the one the project
    /// states — and a project the file says is something else is not that design's project.
    #[test]
    fn a_pass_runs_against_the_design_the_tree_carries_not_the_copy_it_was_handed() {
        use crate::build::application_spec::{examples, parse_spec};

        // The tree states `actors`; the caller hands in a `ramen` decomposition. Both are asked of the
        // same flat `main/`, and their gaps are worded apart — `spire::Actor / spire::Scheduler` against
        // `ramen` — so which design was used is what the answer says, not something to infer.
        let authored = parse_spec(examples::PM25_METER).expect("the worked example parses");
        let handed_in = parse_spec(examples::INSECT_TRAP).expect("the other worked example parses");
        let root = tempfile::tempdir().expect("a temp dir");
        let main = root.path().join("main");
        std::fs::create_dir_all(&main).unwrap();
        std::fs::write(
            main.join("main.cpp"),
            "void app_main() { while (true) {} }\n",
        )
        .unwrap();
        std::fs::write(
            root.path()
                .join(crate::build::idf_projects::COMPOSITION_FILE),
            crate::build::idf_projects::render_composition(&authored).unwrap(),
        )
        .unwrap();

        let (checked, design, gaps) =
            CoordinatorActor::verify_application_against(&serde_json::json!({
                "rootDir": root.path().to_string_lossy(),
                "application": &handed_in,
            }))
            .expect("the check runs");
        assert_eq!(checked.as_path(), root.path());
        assert_eq!(
            design, authored,
            "the design that comes back is the tree's, not the copy the caller handed in"
        );
        let text = gaps.join("\n");
        assert!(
            text.contains("spire::Actor"),
            "the tree states `actors`, and that is the design the pass checked: {gaps:?}"
        );
        assert!(
            !text.contains("`ramen`"),
            "the copy handed in states `ramen`, which is not the design this tree has: {gaps:?}"
        );
    }

    /// **The key the decision is looked up by.** The caller's name when it states one (trimmed, and an
    /// empty field is nothing said); otherwise the root's own name, descended through a wrapper the way the
    /// roots are resolved everywhere else. What is asserted here is *which* name is asked, because a reader
    /// that spelled it differently than the scaffold did would report `absent` for a project that has a
    /// decision — the failure this parameter exists to close.
    ///
    /// The caller's field wins because the *tree does not carry the name its record was filed under*: the
    /// scaffold stores it under the request's `projectName`, and a sheet with a fixed location keeps the
    /// root while the name stays editable. The fallback is the default flow (`<location>/<name>`), where the
    /// two coincide — which is why it is a fallback and not the rule.
    #[test]
    fn the_name_a_decision_is_looked_up_by_is_the_callers_when_it_states_one() {
        let root = tempfile::tempdir().expect("a temp dir");
        let project = root.path().join("pm25-meter");
        std::fs::create_dir_all(&project).unwrap();
        // A build file, so this directory *is* the project rather than another wrapper to descend.
        std::fs::write(project.join("CMakeLists.txt"), "").unwrap();

        // Stated: taken as given, trimmed — and this is the name the scaffold filed the record under, even
        // when it differs from the directory the tree sits in (a fixed-location sheet, a renamed folder).
        assert_eq!(
            CoordinatorActor::params_project_name(
                &serde_json::json!({ "projectName": "  what-the-person-typed  " }),
                &project
            ),
            Some("what-the-person-typed".to_string()),
            "the caller's own name, which is the key the record was written with"
        );
        // Nothing said, twice: a missing field and an empty one are the same thing — the fallback, not a
        // project named " ".
        assert_eq!(
            CoordinatorActor::params_project_name(&serde_json::json!({}), &project),
            Some("pm25-meter".to_string()),
            "the root's own name, which is what the default flow (`<location>/<name>`) makes it"
        );
        assert_eq!(
            CoordinatorActor::params_project_name(
                &serde_json::json!({ "projectName": "   " }),
                &project
            ),
            Some("pm25-meter".to_string()),
            "an empty field is nothing said, not a name"
        );

        // Handed the **wrapper**: the name comes from the project inside it, the way every other root
        // resolution here descends (`resolve_project_root`), so a sheet that opens the outer folder still
        // asks about the project.
        assert_eq!(
            CoordinatorActor::params_project_name(&serde_json::json!({}), root.path()),
            Some("pm25-meter".to_string()),
            "the project, not the folder that holds it"
        );

        // And a root with no name to be looked up by at all is *not* guessed at: the caller answers
        // `unknown` (see `design_freshness`) rather than looking under one the writers invent
        // (`my_project` / `spire-app`) or asserting the empty name a nameless scaffold files under.
        assert_eq!(
            CoordinatorActor::params_project_name(
                &serde_json::json!({}),
                std::path::Path::new("/")
            ),
            None,
            "a filesystem root names no project"
        );
    }
}

#[cfg(test)]
mod application_design_tests {
    use super::*;

    /// **The design the panel shows is the design the tree states**, read back whole and in both of the
    /// structures the viewer needs — and read *without writing*.
    ///
    /// The record beside the composition is left deliberately wrong, so that "writes nothing" is a fact
    /// this test states rather than an intention: the settling read would have repaired it, and this read
    /// must not, because opening a viewer is not a leg that writes a tree.
    #[test]
    fn the_design_reads_back_with_its_file_and_composition() {
        use crate::build::application_spec::{examples, parse_spec};

        let spec = parse_spec(examples::PM25_METER).expect("the worked example parses");
        let root = tempfile::tempdir().expect("a temp dir");
        std::fs::write(
            root.path()
                .join(crate::build::idf_projects::COMPOSITION_FILE),
            crate::build::idf_projects::render_composition(&spec).unwrap(),
        )
        .unwrap();
        std::fs::write(
            root.path()
                .join(crate::build::idf_projects::APPLICATION_FILE),
            "{ this is not a composition }",
        )
        .unwrap();

        let reply = CoordinatorActor::handle_project_application_design(
            &serde_json::json!({ "root": root.path().to_string_lossy() }),
        );
        assert_eq!(
            reply["file"],
            serde_json::json!(crate::build::idf_projects::COMPOSITION_FILE),
            "the file the design is read from names the thing to open: {reply}"
        );
        assert_eq!(
            reply["spec"],
            serde_json::to_value(&spec).expect("the design serializes"),
            "the design comes back whole: {reply}"
        );
        assert_eq!(
            reply["yaml"],
            serde_json::json!(crate::build::idf_projects::render_composition(&spec).unwrap()),
            "and so does the composition as the file holds it: {reply}"
        );
        assert_eq!(
            std::fs::read_to_string(
                root.path()
                    .join(crate::build::idf_projects::APPLICATION_FILE)
            )
            .unwrap(),
            "{ this is not a composition }",
            "reading the design wrote nothing: the record is exactly as it was"
        );

        // A tree nobody designed states nothing — an answer, not an error, with no file named either.
        let undesigned = tempfile::tempdir().expect("a temp dir");
        let reply = CoordinatorActor::handle_project_application_design(
            &serde_json::json!({ "root": undesigned.path().to_string_lossy() }),
        );
        assert!(
            reply.get("error").is_none(),
            "nothing stated is not a failure: {reply}"
        );
        assert_eq!(reply["spec"], serde_json::Value::Null, "{reply}");
        assert_eq!(reply["yaml"], serde_json::Value::Null, "{reply}");
        assert_eq!(reply["file"], serde_json::Value::Null, "{reply}");

        // A root that was not given is refused by name rather than read as the current directory.
        let reply = CoordinatorActor::handle_project_application_design(&serde_json::json!({}));
        assert!(
            reply["error"]
                .as_str()
                .unwrap_or_default()
                .contains("'root'"),
            "the refusal names the field it needs: {reply}"
        );
    }

    /// **The panel's save is the panel's reading plus a write** — the same spec, the same board answer,
    /// and the file it landed in, so the review beside an editor can follow an edit without a second
    /// call. And the text is written **as typed**: a comment is what the file's own editing keeps, which
    /// is the whole difference between this door and the compose door.
    ///
    /// The refusal is the other half: a text the core does not accept leaves the tree exactly as it was,
    /// so the panel saving an edit can never be how a broken composition reaches a project.
    #[test]
    fn a_saved_composition_is_its_reading_plus_the_file_it_landed_in() {
        use crate::build::application_spec::{examples, parse_spec};
        use crate::build::idf_projects::{render_composition, COMPOSITION_FILE};

        let spec = parse_spec(examples::PM25_METER).expect("the worked example parses");
        let root = tempfile::tempdir().expect("a temp dir");
        let edited = format!(
            "# edited in the design panel\n{}",
            render_composition(&spec).unwrap()
        );

        let reply = CoordinatorActor::handle_create_project_save_composition(&serde_json::json!({
            "rootDir": root.path().to_string_lossy(),
            "text": edited,
        }));
        assert!(
            reply.get("error").is_none(),
            "a design that holds together is saved: {reply}"
        );
        assert_eq!(
            reply["spec"],
            serde_json::to_value(&spec).expect("the design serializes"),
            "the answer is the reading, so a caller decodes one thing: {reply}"
        );
        assert_eq!(
            reply["file"]["written"],
            serde_json::json!(true),
            "and it says the text is the file's now: {reply}"
        );
        assert_eq!(
            std::fs::read_to_string(root.path().join(COMPOSITION_FILE)).unwrap(),
            edited,
            "written as typed — the comment is the file's own"
        );

        // **A refused save lands nothing.** The file still holds the design the tree is built from, so a
        // typo cannot reach a project through this door.
        let reply = CoordinatorActor::handle_create_project_save_composition(&serde_json::json!({
            "rootDir": root.path().to_string_lossy(),
            "text": "framework: actors\nunits: [\n",
        }));
        assert!(
            reply["error"]
                .as_str()
                .is_some_and(|error| error.contains("not a composition")),
            "the refusal is the parser's own words: {reply}"
        );
        assert_eq!(
            std::fs::read_to_string(root.path().join(COMPOSITION_FILE)).unwrap(),
            edited,
            "a refused save writes nothing"
        );

        // The tree it writes into is required, and named when it is missing.
        let reply = CoordinatorActor::handle_create_project_save_composition(
            &serde_json::json!({ "text": "framework: actors\n" }),
        );
        assert!(
            reply["error"]
                .as_str()
                .unwrap_or_default()
                .contains("'rootDir'"),
            "the refusal names the field it needs: {reply}"
        );
    }
}

#[cfg(test)]
mod fact_reference_tests {
    use super::*;

    fn chunk(domain: &str, source_path: &str, text: &str) -> RagChunkResult {
        RagChunkResult {
            domain: domain.to_string(),
            source_path: source_path.to_string(),
            chunk_index: 0,
            text: text.to_string(),
            score: 1.0,
        }
    }

    #[test]
    fn a_document_is_named_by_its_file_not_its_path() {
        assert_eq!(document_name("docs/sht20.md"), "sht20.md");
        assert_eq!(document_name("components/si7021/si7021.c"), "si7021.c");
        assert_eq!(document_name("sht20.md"), "sht20.md");
    }

    /// The failure a live fill showed: `top_k = 3` against a small corpus returns the part's own
    /// document **and** its neighbours, and recording all three claimed a `sht20` spec stood on
    /// `sht30.md` and `bmi270.md`.
    #[test]
    fn a_section_contributes_its_top_document_and_not_its_neighbours() {
        let sections = vec![
            (
                "The device's own protocol".to_string(),
                vec![
                    chunk("device-facts", "docs/sht20.md", "0xF3 measure temperature"),
                    chunk("device-facts", "docs/sht30.md", "0x2400 measure"),
                    chunk("device-facts", "docs/bmi270.md", "0x24 chip id"),
                ],
            ),
            (
                "Somebody else's driver".to_string(),
                vec![
                    // A chunk with no text is not a source, so the next one is the section's answer.
                    chunk("esp-idf-lib", "components/si7021/si7021.c", "   "),
                    chunk(
                        "esp-idf-lib",
                        "components/sht3x/sht3x.c",
                        "static int measure",
                    ),
                ],
            ),
        ];

        let facts = documents_from_sections(&sections, "sht20");
        let pairs: Vec<(&str, &str)> = facts
            .iter()
            .map(|f| (f.corpus.as_str(), f.source.as_str()))
            .collect();
        assert_eq!(
            pairs,
            vec![("device-facts", "sht20.md"), ("esp-idf-lib", "sht3x.c")],
            "the part's own document and the precedent's answer, never the neighbours"
        );
    }

    /// The near miss can rank **above** the part's own document — measured, after a batch
    /// regeneration wrote `bmi270.md` into `axp2101`'s spec and `gt911.md` into `ili9342`'s. The
    /// neighbour is still shown to the model as context; what it must never be is the evidence the
    /// spec says it stands on.
    #[test]
    fn a_neighbour_above_the_parts_own_document_is_never_recorded() {
        let sections = vec![(
            "The device's own protocol".to_string(),
            vec![
                chunk("device-facts", "docs/bmi270.md", "0x24 chip id"),
                chunk("device-facts", "docs/axp2101.md", "0x4A IC type"),
            ],
        )];
        let facts = documents_from_sections(&sections, "axp2101");
        let pairs: Vec<(&str, &str)> = facts
            .iter()
            .map(|f| (f.corpus.as_str(), f.source.as_str()))
            .collect();
        assert_eq!(
            pairs,
            vec![("device-facts", "axp2101.md")],
            "the first chunk is another part's: the spec does not stand on it"
        );

        // And when the part's document was not retrieved at all, the section contributes nothing.
        let only_the_neighbour = vec![(
            "The device's own protocol".to_string(),
            vec![chunk("device-facts", "docs/bmi270.md", "0x24 chip id")],
        )];
        assert!(
            documents_from_sections(&only_the_neighbour, "axp2101").is_empty(),
            "a near miss is not a document the spec stands on"
        );
    }

    #[test]
    fn a_corpus_that_answered_with_nothing_records_nothing() {
        let sections = vec![(
            "The device's own protocol".to_string(),
            vec![chunk("device-facts", "docs/sht20.md", "   ")],
        )];
        assert!(
            documents_from_sections(&sections, "sht20").is_empty(),
            "an empty chunk is not a document the spec stands on"
        );
    }

    /// **A tree that does not match its design is not built.** The gaps name a file and a line, and a
    /// build of that tree would answer "it compiles" — which is true and useless. So the gate refuses,
    /// and says how to override it; with `force`, the same tree passes and the gaps are still reported.
    #[test]
    fn a_tree_that_does_not_match_its_design_is_not_built() {
        let root = tempfile::tempdir().expect("a temp dir");
        let main = root.path().join("main");
        std::fs::create_dir_all(&main).unwrap();
        // A `published` component is a managed dependency, so `radio::BusHandle` is a type no bus could
        // ever open — the exact structure of gap this refuses on.
        std::fs::write(
            main.join("main.cpp"),
            "#include <actor.hpp>\n\
             namespace {\n\
             radio::BusHandle radio_handle{};\n\
             }\n",
        )
        .unwrap();
        std::fs::write(
            root.path()
                .join(crate::build::idf_projects::COMPOSITION_FILE),
            r#"framework: actors
board:
  board: waveshare-esp32-p4-wifi6
  chip: esp32p4
  bsp: waveshare/esp32_p4_platform
  hal: bsp
resources:
  - name: radio
    roles:
      - radio.bluetooth
    via: published
    bus: sdio
units:
  - id: radio
    kind: component
    role: driver
    source: published
    registry: espressif/esp_hosted
    provides: the radio
    bus: sdio
  - id: hub
    kind: actor
    message: HubInbox
    state: the link
    uses:
      - radio
    sends_to:
      - view
  - id: view
    kind: actor
    message: Report
    state: the screen
wiring:
  - hub -> view
"#,
        )
        .unwrap();

        let refusal = CoordinatorActor::composition_build_gate(&serde_json::json!({
            "rootDir": root.path().to_string_lossy(),
        }))
        .expect_err("a tree with a gap is not built")
        .into_answer();

        assert_eq!(
            refusal.get("phase").and_then(|v| v.as_str()),
            Some("composition"),
            "the phase says which leg refused: {refusal}"
        );
        assert_eq!(refusal.get("ok").and_then(|v| v.as_bool()), Some(false));
        let gaps = refusal
            .get("gaps")
            .and_then(|v| v.as_array())
            .expect("the gaps are in the answer");
        assert_eq!(gaps.len(), 1, "the one invented handle: {gaps:?}");
        assert!(
            gaps[0]
                .as_str()
                .unwrap_or_default()
                .contains("radio_handle"),
            "and it is named: {gaps:?}"
        );
        let error = refusal
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        assert!(
            error.contains("Nothing was built") && error.contains("force: true"),
            "the refusal says what happened and how to go on: {error}"
        );
        assert!(
            refusal.get("build").is_none() && refusal.get("manifest").is_none(),
            "nothing ran: the manifest was not settled and nothing was compiled: {refusal}"
        );

        // The same tree, told to build anyway: the gate opens and still carries the gap.
        let (_, spec, gaps) = CoordinatorActor::composition_build_gate(&serde_json::json!({
            "rootDir": root.path().to_string_lossy(),
            "force": true,
        }))
        .expect("force builds the tree as it stands");
        assert_eq!(gaps.len(), 1, "the gap is reported, not swallowed");
        assert_eq!(spec.board.chip, "esp32p4", "and the board is the design's");
    }

    /// **A repair that never ran is absent, and one that ran says what it did.** The field is read beside
    /// the gaps by a caller deciding whether to look at the files again, so `rounds: 0` must not appear as
    /// a report of a repair that wrote nothing — an absent field and "nothing was rewritten" are the same
    /// JSON otherwise, and they are different facts.
    #[test]
    fn a_refill_report_is_absent_until_a_round_runs() {
        let untouched = CompositionRefill::default();
        assert!(
            untouched.answer(2).is_none(),
            "no round ran, so there is nothing to report"
        );

        let mut report = CompositionRefill {
            rounds: 1,
            gaps_before: 2,
            ..CompositionRefill::default()
        };
        report.rewritten.push("main/main.cpp".to_string());
        report.note_unrepaired("the composition uses no `spire::Actor`");
        // Twice, because a gap that survives a round is reported in every round it survived.
        report.note_unrepaired("the composition uses no `spire::Actor`");

        let answer = report.answer(1).expect("a round ran");
        assert_eq!(answer["rounds"], 1);
        assert_eq!(answer["gapsBefore"], 2);
        assert_eq!(answer["gapsAfter"], 1);
        assert_eq!(answer["rewritten"][0], "main/main.cpp");
        assert_eq!(
            answer["unrepaired"].as_array().map(|gaps| gaps.len()),
            Some(1),
            "a repeated gap is one entry: {answer}"
        );

        // The same report rides on a refusal, so one answer says what is left and what it cost.
        let refusal = report.attach(CoordinatorActor::gaps_refusal(vec!["left".to_string()]), 1);
        assert_eq!(refusal["phase"], "composition");
        assert_eq!(refusal["refill"]["rounds"], 1);
        assert_eq!(refusal["gaps"][0], "left");
    }

    /// **The request has to name a tree, and the tree a design.** Neither is a gap in the tree, so neither
    /// arrives as a list of gaps: the reason is a sentence, the phase says which leg said it, and a caller
    /// can tell "I was asked wrongly" from "the tree is wrong" before reading a word of it.
    #[test]
    fn a_build_of_a_composition_needs_a_tree_and_a_design() {
        let no_root = CoordinatorActor::composition_build_gate(&serde_json::json!({}))
            .expect_err("no tree to build")
            .into_answer();
        assert_eq!(
            no_root.get("phase").and_then(|v| v.as_str()),
            Some("composition"),
            "the leg that refused is still the composition's: {no_root}"
        );
        let message = no_root
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        assert!(
            message.contains("rootDir"),
            "the refusal names what the request is missing: {message}"
        );
        assert_eq!(
            no_root
                .get("gaps")
                .and_then(|v| v.as_array())
                .map(|gaps| gaps.len()),
            Some(1),
            "and the sentence is in `gaps` too, so a reader of either field sees it: {no_root}"
        );
        assert!(
            no_root.get("build").is_none(),
            "nothing was compiled: {no_root}"
        );

        let root = tempfile::tempdir().expect("a temp dir");
        let no_design = CoordinatorActor::composition_build_gate(&serde_json::json!({
            "rootDir": root.path().to_string_lossy(),
        }))
        .expect_err("a tree with no composition")
        .into_answer();
        assert_eq!(
            no_design.get("phase").and_then(|v| v.as_str()),
            Some("composition"),
            "a tree nobody designed is not built against nothing: {no_design}"
        );
        let message = no_design
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        assert!(
            message.contains("composition"),
            "and it says the tree states no design: {message}"
        );
    }
}

/// The agentic loop's one decision, in isolation: is this reply a tool round or the answer?
///
/// The two failure modes are asymmetric and both silent. A tool round classified as text
/// returns half-finished markup as the assistant's reply; text classified as a tool round
/// burns every round executing nothing and shows the user an empty turn.
#[cfg(test)]
mod llm_tool_loop_tests {
    use super::{
        application_flow_after, component_flow_after, composition_written, ApplicationFlow,
        ComponentFlow, CoordinatorActor,
    };

    #[test]
    fn a_native_tool_call_is_a_tool_round_not_an_answer() {
        let response = serde_json::json!({
            "role": "assistant",
            "content": null,
            "tool_calls": [{
                "id": "call_1",
                "type": "function",
                "function": {
                    "name": "platform/validate",
                    "arguments": "{\"yaml\":\"id: x\"}"
                }
            }]
        })
        .to_string();

        let (calls, text) = CoordinatorActor::tool_calls_or_text(&response);
        assert_eq!(calls.len(), 1, "the native array is what gets executed");
        assert_eq!(calls[0]["function"]["name"], "platform/validate");
        assert!(
            text.is_empty(),
            "a tool round has no answer to show the user: {text:?}"
        );
    }

    #[test]
    fn a_content_reply_is_the_answer_even_in_the_message_envelope() {
        // What the model sends when it is done: the OpenAI message structure, content present.
        let response = serde_json::json!({
            "role": "assistant",
            "content": "Captured the board."
        })
        .to_string();

        let (calls, text) = CoordinatorActor::tool_calls_or_text(&response);
        assert!(calls.is_empty(), "there is nothing to execute: {calls:?}");
        assert_eq!(text, "Captured the board.");
    }

    #[test]
    fn dsml_left_in_plain_text_is_still_a_tool_round() {
        // The structure that used to reach the user verbatim: doubled full-width pipes, a
        // space before `invoke`, and the `calls` wrapper.
        let response = "<｜｜DSML｜｜ calls>\n  \
             <｜｜DSML｜｜ invoke name=\"platform/write\">\n    \
             <｜｜DSML｜｜ parameter name=\"kind\" string=\"true\">board</｜｜DSML｜｜ parameter>\n  \
             </｜｜DSML｜｜ invoke>\n</｜｜DSML｜｜ calls>";

        let (calls, text) = CoordinatorActor::tool_calls_or_text(response);
        assert_eq!(
            calls.len(),
            1,
            "the fallback parser must see through the markup"
        );
        assert_eq!(calls[0]["function"]["name"], "platform/write");
        assert!(text.is_empty());
    }

    #[test]
    fn prose_that_mentions_invoke_is_left_as_text() {
        let response = "I will invoke the tool once the YAML validates.";
        let (calls, text) = CoordinatorActor::tool_calls_or_text(response);
        assert!(calls.is_empty(), "no markup, no calls: {calls:?}");
        assert_eq!(text, response);
    }

    fn tool(name: &str) -> spire_core::actors::messages::ToolInfo {
        spire_core::actors::messages::ToolInfo {
            name: name.to_string(),
            description: String::new(),
            input_schema: serde_json::json!({"type": "object"}),
        }
    }

    /// The capture filter is the difference between a workflow and a wander: the tools that
    /// invited `filesystem_list`/`workspace/getFolders` exploration must not be advertised,
    /// and every tool the loop itself needs must survive.
    #[test]
    fn a_capture_is_offered_only_the_workflow_tools() {
        let registry = vec![
            tool("platform/validate"),
            tool("platform/write"),
            tool("platforms/reload"),
            tool("search/web"),
            tool("search/web_extract"),
            tool("registry/search"),
            tool("registry/component"),
            tool("terminal_execute"),
            tool("filesystem_list"),
            tool("filesystem_read"),
            tool("workspace/getFolders"),
            tool("rag/list-domains"),
            tool("build_build"),
            tool("git_status"),
        ];

        let surface = CoordinatorActor::capture_tool_surface(registry);
        let names: Vec<&str> = surface.iter().map(|t| t.name.as_str()).collect();

        for kept in [
            "platform/validate",
            "platform/write",
            "platforms/reload",
            "search/web",
            "search/web_extract",
            "registry/search",
            "registry/component",
            "terminal_execute",
        ] {
            assert!(names.contains(&kept), "`{kept}` is the workflow: {names:?}");
        }
        for withheld in [
            "filesystem_list",
            "filesystem_read",
            "workspace/getFolders",
            "rag/list-domains",
            "build_build",
            "git_status",
        ] {
            assert!(
                !names.contains(&withheld),
                "`{withheld}` would invite the exploration that lost the capture: {names:?}"
            );
        }
    }

    /// A tool the build manager **lists** but the coordinator **answers** has to be dispatched by
    /// the chat loop as well, not sent on to the registry: `idf_component_edit` is what a component
    /// turn fills through, and the registry's build-manager handler does not know the name. The same
    /// is true of the others, which the chat surface advertises in ordinary turns.
    ///
    /// The record verbs are on this list for a reason of its own: the registry's handler reads **and
    /// writes** the project graph, while a component in the library lives in the library's own store
    /// (`component_graph_for`). Routed the other way, the audit of a component the flow just filled
    /// would answer `GraphDb not initialized` with no project open — the bug the sheet's buttons had,
    /// reached from the other end — and a revision would land in a store none of the reads look at.
    #[test]
    fn the_chat_loop_answers_the_tools_the_coordinator_owns() {
        for owned in [
            "build_autofix",
            "modify_code",
            "idf_component_edit",
            "idf_component_history",
            "idf_component_audit",
            "idf_component_repair",
            "idf_component_spec",
            // The project-authoring doors: a model offered one must reach the same handler the UI
            // does, or it comes back "Unknown build tool".
            "createProject/BriefApplication",
            "createProject/ComposeApplication",
            "createProject/Scaffold",
            "createProject/Fill",
            "createProject/VerifyApplication",
            "createProject/FinalizeManifest",
            "createProject/BuildComposition",
        ] {
            assert!(
                CoordinatorActor::is_coordinator_tool(owned),
                "`{owned}` is answered by the coordinator, not the registry"
            );
        }
        for registry_tool in ["idf_add_component", "search/web", "platform/write"] {
            assert!(
                !CoordinatorActor::is_coordinator_tool(registry_tool),
                "`{registry_tool}` belongs to the registry"
            );
        }
    }

    /// The component filter is the capture filter's sibling: the add and the fill survive, the
    /// platform writer and the repository-exploration tools do not. A component turn that could
    /// call `platform/write` would write the wrong artifact.
    #[test]
    fn a_component_create_is_offered_only_the_component_tools() {
        let registry = vec![
            tool("idf_add_component"),
            tool("idf_component_edit"),
            tool("idf_component_audit"),
            tool("idf_component_repair"),
            tool("rag/search"),
            tool("search/web"),
            tool("registry/search"),
            tool("terminal_execute"),
            tool("platform/write"),
            tool("platform/validate"),
            tool("platforms/reload"),
            tool("filesystem_list"),
            tool("workspace/getFolders"),
            tool("build_build"),
        ];

        let surface = CoordinatorActor::component_create_tool_surface(registry);
        let names: Vec<&str> = surface.iter().map(|t| t.name.as_str()).collect();

        for kept in [
            "idf_add_component",
            "idf_component_edit",
            // The flow's end: the record a kept fill left is read by the audit, corrected where
            // the correction is computable by the repair.
            "idf_component_audit",
            "idf_component_repair",
            "rag/search",
            "search/web",
            "registry/search",
            "terminal_execute",
        ] {
            assert!(names.contains(&kept), "`{kept}` is the workflow: {names:?}");
        }
        for withheld in [
            "platform/write",
            "platform/validate",
            "platforms/reload",
            "filesystem_list",
            "workspace/getFolders",
            "build_build",
        ] {
            assert!(
                !names.contains(&withheld),
                "`{withheld}` belongs to another flow: {names:?}"
            );
        }
    }

    /// The application filter is its own surface: the compose doors survive, and neither another
    /// flow's writer (`platform/write`, `idf_add_component`) nor the repository-exploration tools do.
    #[test]
    fn an_application_create_is_offered_only_the_compose_doors() {
        let registry = vec![
            tool("createProject/BriefApplication"),
            tool("createProject/ComposeApplication"),
            tool("createProject/Scaffold"),
            tool("createProject/Fill"),
            tool("createProject/VerifyApplication"),
            tool("createProject/BuildComposition"),
            tool("rag/search"),
            tool("search/web"),
            tool("platform/write"),
            tool("idf_add_component"),
            tool("filesystem_list"),
            tool("workspace/getFolders"),
            tool("build_build"),
        ];

        let surface = CoordinatorActor::application_create_tool_surface(registry);
        let names: Vec<&str> = surface.iter().map(|t| t.name.as_str()).collect();

        for kept in [
            "createProject/BriefApplication",
            "createProject/ComposeApplication",
            "createProject/Scaffold",
            "createProject/Fill",
            "createProject/VerifyApplication",
            "createProject/BuildComposition",
            "rag/search",
            "search/web",
        ] {
            assert!(names.contains(&kept), "`{kept}` is the workflow: {names:?}");
        }
        for withheld in [
            "platform/write",
            "idf_add_component",
            "filesystem_list",
            "workspace/getFolders",
            "build_build",
        ] {
            assert!(
                !names.contains(&withheld),
                "`{withheld}` belongs to another flow: {names:?}"
            );
        }
    }

    /// The application flow has exactly two transitions, and both are read from the doors' own
    /// results: a brief moves `Describing` → `Briefed`, a composition closes it, and a refusal moves
    /// nothing — the sentence that answers a refusal is still this flow's turn.
    #[test]
    fn the_application_flow_moves_only_on_a_door_that_answered() {
        let brief = serde_json::json!({
            "tool_call_id": "call_1",
            "tool_name": "createProject/BriefApplication",
            "result": { "brief": { "summary": "a PM2.5 meter" } },
        });
        assert_eq!(
            application_flow_after(Some(ApplicationFlow::Describing), &[brief.clone()]),
            Some(ApplicationFlow::Briefed)
        );

        let composed = serde_json::json!({
            "tool_call_id": "call_2",
            "tool_name": "createProject/ComposeApplication",
            "result": { "spec": { "framework": "actors" }, "composition": "…" },
        });
        assert_eq!(
            application_flow_after(Some(ApplicationFlow::Briefed), &[composed]),
            None,
            "a composition is the flow's end"
        );

        let refused = serde_json::json!({
            "tool_call_id": "call_3",
            "tool_name": "createProject/ComposeApplication",
            "result": { "error": "the composition names an unknown capability" },
        });
        assert_eq!(
            application_flow_after(Some(ApplicationFlow::Briefed), &[refused]),
            Some(ApplicationFlow::Briefed),
            "a refusal leaves the flow where the person can answer it"
        );

        // A tool call that is not one of the doors changes nothing, and opens nothing.
        let other = serde_json::json!({
            "tool_call_id": "call_4",
            "tool_name": "search/web",
            "result": { "results": [] },
        });
        assert_eq!(
            application_flow_after(Some(ApplicationFlow::Describing), &[other.clone()]),
            Some(ApplicationFlow::Describing)
        );
        assert_eq!(
            application_flow_after(None, &[other]),
            None,
            "nothing outside a description opens the flow"
        );

        // A brief and a composition in one round leave nothing open — a model that did both in one
        // turn is finished, not stuck between stages.
        assert_eq!(
            application_flow_after(
                Some(ApplicationFlow::Describing),
                &[brief, composed_again()]
            ),
            None
        );
    }

    /// **A written composition is read from the door's own `file`, not from the answer's prose.** The
    /// flag exists so an open project re-reads its design the moment the file lands; a compose that
    /// named no tree, a tree that kept a person's file, and a refusal all wrote nothing to re-read.
    #[test]
    fn a_written_composition_is_read_from_the_doors_file() {
        let wrote = serde_json::json!({
            "tool_call_id": "call_1",
            "tool_name": "createProject/ComposeApplication",
            "result": {
                "spec": { "framework": "actors" },
                "file": {
                    "path": "/tmp/meter/composition.spire",
                    "written": true,
                    "note": null
                }
            },
        });
        assert!(
            composition_written(&[wrote]),
            "a written file is the artifact"
        );

        let kept = serde_json::json!({
            "tool_call_id": "call_2",
            "tool_name": "createProject/ComposeApplication",
            "result": {
                "spec": { "framework": "actors" },
                "file": {
                    "path": "/tmp/meter/composition.spire",
                    "written": false,
                    "note": "holds a person's edits, so it was left alone"
                }
            },
        });
        assert!(
            !composition_written(&[kept]),
            "a tree that kept a person's file did not change"
        );

        let no_tree = serde_json::json!({
            "tool_call_id": "call_3",
            "tool_name": "createProject/ComposeApplication",
            "result": { "spec": { "framework": "actors" } },
        });
        assert!(
            !composition_written(&[no_tree]),
            "a compose asked for a design and no tree wrote nothing to read back"
        );

        let refused = serde_json::json!({
            "tool_call_id": "call_4",
            "tool_name": "createProject/ComposeApplication",
            "result": { "error": "the board is not in the catalogue" },
        });
        assert!(!composition_written(&[refused]), "a refusal wrote nothing");

        let other = serde_json::json!({
            "tool_call_id": "call_5",
            "tool_name": "createProject/BriefApplication",
            "result": { "brief": { "summary": "a PM2.5 meter" } },
        });
        assert!(
            !composition_written(&[other]),
            "a brief is not a composition and writes no file"
        );
    }

    fn composed_again() -> serde_json::Value {
        serde_json::json!({
            "tool_call_id": "call_5",
            "tool_name": "createProject/ComposeApplication",
            "result": { "spec": { "framework": "actors" } },
        })
    }

    /// The cap must never surface as an empty turn. A capture that ran out of steps asks for
    /// the target it never had; any other chat asks for the detail it was missing.
    #[test]
    fn a_capped_turn_still_says_what_to_do_next() {
        let board = CoordinatorActor::unfinished_turn_message(true, false, &None, None);
        assert!(!board.trim().is_empty(), "a capped capture is not silent");
        assert!(
            board.contains("which board"),
            "it names the missing target: {board}"
        );

        let chip = CoordinatorActor::unfinished_turn_message(true, true, &None, None);
        assert!(
            !chip.trim().is_empty(),
            "a capped chip capture is not silent"
        );
        assert!(
            chip.contains("which chip"),
            "it names the missing chip: {chip}"
        );
        assert!(
            !chip.contains("which board"),
            "a chip capture must not ask for a board: {chip}"
        );

        let component = CoordinatorActor::unfinished_turn_message(
            false,
            false,
            &Some(ComponentFlow::Adding),
            None,
        );
        assert!(
            !component.trim().is_empty(),
            "a capped component create is not silent"
        );
        assert!(
            component.contains("driver") && component.contains("library"),
            "it names the kind the create needs: {component}"
        );
        assert!(
            !component.contains("which board") && !component.contains("which chip"),
            "a component create asks for neither a board nor a chip: {component}"
        );

        // The stage after the add is a different question: the component exists, so the person is
        // asked for its code — and the component is *named*, because an answer to this message is a
        // sentence with no noun in it.
        let filling = CoordinatorActor::unfinished_turn_message(
            false,
            false,
            &Some(ComponentFlow::Filling {
                name: "rolling_average".to_string(),
                kind: "library".to_string(),
                root: "/tmp/lib".to_string(),
            }),
            None,
        );
        assert!(
            filling.contains("rolling_average"),
            "a capped fill names the component it was filling: {filling}"
        );
        assert!(
            !filling.contains("driver") && !filling.contains("library"),
            "the kind was decided by the add, so a capped fill must not ask for it again: {filling}"
        );

        // And once the fill is kept, the missing step is the record's answer — named, because the
        // next sentence is the one that has to send the model back to the audit.
        let auditing = CoordinatorActor::unfinished_turn_message(
            false,
            false,
            &Some(ComponentFlow::Auditing {
                name: "rolling_average".to_string(),
                kind: "library".to_string(),
                root: "/tmp/lib".to_string(),
            }),
            None,
        );
        assert!(
            auditing.contains("rolling_average") && auditing.contains("idf_component_audit"),
            "a capped audit names the component and the call that finishes it: {auditing}"
        );
        assert!(
            !auditing.contains("a driver (the part and its bus)"),
            "the fill already landed, so a capped audit must not ask what to build: {auditing}"
        );

        let chat = CoordinatorActor::unfinished_turn_message(false, false, &None, None);
        assert!(!chat.trim().is_empty(), "a capped chat is not silent");
        assert!(
            !chat.contains("which board"),
            "a plain chat must not ask for a board: {chat}"
        );

        // The application flow's two stages need two different things: a description and a board
        // before the brief, a board and the composition after it.
        let describing = CoordinatorActor::unfinished_turn_message(
            false,
            false,
            &None,
            Some(ApplicationFlow::Describing),
        );
        assert!(
            describing.contains("which board"),
            "a capped description asks for the board it cannot compose without: {describing}"
        );
        let briefed = CoordinatorActor::unfinished_turn_message(
            false,
            false,
            &None,
            Some(ApplicationFlow::Briefed),
        );
        assert!(
            briefed.contains("composition") && briefed.contains("board"),
            "a capped composition names the artifact and the missing board: {briefed}"
        );
    }

    // ── The component flow's transition table ────────────────────────────────────────────────
    //
    // One function decides whether the flow is open, what it is about, and whether it is finished,
    // and it reads the *tool results* rather than the model's prose. That is what these tests pin:
    // the table in `docs/in-app-component-authoring.md`, with the model held constant.

    /// An `idf_add_component` result as the tool returns it: the identity it actually wrote, and the
    /// files it wrote.
    fn add_result(name: &str, kind: &str, root: &str, files: &[&str]) -> serde_json::Value {
        serde_json::json!({
            "tool_call_id": "call_add",
            "tool_name": "idf_add_component",
            "result": {
                "component": name,
                "kind": kind,
                "root": root,
                "files": files,
            }
        })
    }

    /// An `idf_component_edit` result — kept or refused (in which case the tree was rolled back and
    /// the result carries the refusal instead of a verdict).
    fn edit_result(component: &str, success: bool) -> serde_json::Value {
        serde_json::json!({
            "tool_call_id": "call_edit",
            "tool_name": "idf_component_edit",
            "result": { "component": component, "success": success }
        })
    }

    fn filling_at(name: &str, kind: &str, root: &str) -> Option<ComponentFlow> {
        Some(ComponentFlow::Filling {
            name: name.to_string(),
            kind: kind.to_string(),
            root: root.to_string(),
        })
    }

    fn filling(name: &str) -> Option<ComponentFlow> {
        filling_at(name, "library", "/tmp/lib")
    }

    fn auditing_at(name: &str, kind: &str, root: &str) -> Option<ComponentFlow> {
        Some(ComponentFlow::Auditing {
            name: name.to_string(),
            kind: kind.to_string(),
            root: root.to_string(),
        })
    }

    fn auditing(name: &str) -> Option<ComponentFlow> {
        auditing_at(name, "library", "/tmp/lib")
    }

    /// An `idf_component_audit` result as `audit_answer` structures it: one entry per component, each
    /// with the findings the check reported. The top-level `problems` is a **count**, which is why
    /// the transition reads the entry that names the component rather than the total.
    fn audit_result(entries: &[(&str, &[&str])]) -> serde_json::Value {
        let components: Vec<serde_json::Value> = entries
            .iter()
            .map(|(component, problems)| {
                serde_json::json!({
                    "component": component,
                    "origin": "graph",
                    "problems": problems,
                })
            })
            .collect();
        let problems: usize = entries.iter().map(|(_, problems)| problems.len()).sum();
        serde_json::json!({
            "tool_call_id": "call_audit",
            "tool_name": "idf_component_audit",
            "result": {
                "root": "/tmp/lib",
                "audited": components.len(),
                "problems": problems,
                "components": components,
            }
        })
    }

    /// An `idf_component_repair` result: one outcome per component, with the counts the sheet draws.
    fn repair_result(component: &str, outcome: &str) -> serde_json::Value {
        let repaired = usize::from(outcome == "repaired");
        let refused = usize::from(outcome == "refused");
        let clean = usize::from(outcome == "clean");
        serde_json::json!({
            "tool_call_id": "call_repair",
            "tool_name": "idf_component_repair",
            "result": {
                "root": "/tmp/lib",
                "repaired": repaired,
                "refused": refused,
                "clean": clean,
                "components": [{
                    "component": component,
                    "outcome": outcome,
                    "problems": [],
                    "facts": [],
                }]
            }
        })
    }

    /// The add is the transition into `Filling`, and it takes its identity from the **result**: the
    /// chat flow never sends a `root`, so the library the tool resolved is the only thing that can
    /// name where the component is.
    #[test]
    fn the_add_moves_the_flow_from_adding_to_filling() {
        let round = [add_result(
            "rolling_average",
            "library",
            "/tmp/lib-scratch",
            &["include/rolling_average.hpp"],
        )];
        let (flow, kept) = component_flow_after(Some(ComponentFlow::Adding), &round);
        assert_eq!(
            flow,
            filling_at("rolling_average", "library", "/tmp/lib-scratch")
        );
        assert!(!kept, "an add is not a fill");

        // An add that wrote **nothing** — a refusal carries `error` and no `files` — leaves the
        // flow where it was. The component is still to be decided, so the guidance still asks.
        let refused = [serde_json::json!({
            "tool_call_id": "call_add",
            "tool_name": "idf_add_component",
            "result": { "error": "components/rolling_average is already in this library" }
        })];
        let (flow, kept) = component_flow_after(Some(ComponentFlow::Adding), &refused);
        assert_eq!(flow, Some(ComponentFlow::Adding));
        assert!(!kept);

        // And a result that does not name what it wrote cannot be filled by name later: staying in
        // `Adding` is the honest answer rather than a flow that guesses.
        let anonymous = [serde_json::json!({
            "tool_call_id": "call_add",
            "tool_name": "idf_add_component",
            "result": { "files": ["include/x.hpp"] }
        })];
        let (flow, _) = component_flow_after(Some(ComponentFlow::Adding), &anonymous);
        assert_eq!(flow, Some(ComponentFlow::Adding));
    }

    /// A **kept** fill is the gate's answer, and the record is the next question: the flow moves to
    /// `Auditing` instead of closing. `up_to_date` counts, because the files already said what was
    /// asked and the component is filled either way.
    #[test]
    fn a_kept_fill_moves_the_flow_to_auditing_and_a_refused_one_does_not() {
        let kept = [edit_result("rolling_average", true)];
        let (flow, kept_fill) = component_flow_after(filling("rolling_average"), &kept);
        assert_eq!(
            flow,
            auditing("rolling_average"),
            "the gate spoke; the record has not been asked"
        );
        assert!(kept_fill, "a kept fill moves the component's status");

        let up_to_date = [serde_json::json!({
            "tool_call_id": "call_edit",
            "tool_name": "idf_component_edit",
            "result": { "component": "rolling_average", "success": true, "up_to_date": true }
        })];
        let (flow, kept_fill) = component_flow_after(filling("rolling_average"), &up_to_date);
        assert_eq!(flow, auditing("rolling_average"));
        assert!(kept_fill);

        // A refused round was rolled back byte for byte, so nothing changed. The natural next
        // sentence is a retry, and the flow has to still be there to carry it.
        let refused = [edit_result("rolling_average", false)];
        let (flow, kept_fill) = component_flow_after(filling("rolling_average"), &refused);
        assert_eq!(flow, filling("rolling_average"));
        assert!(!kept_fill);
    }

    /// The audit is the flow's end — and only a **clean** one. A finding keeps it in `Auditing`,
    /// because the correction (and the words a person needs in order to ask for one) lives on the
    /// other side of that state.
    #[test]
    fn a_clean_audit_ends_the_flow_and_a_finding_keeps_it() {
        let clean = [audit_result(&[("rolling_average", &[])])];
        let (flow, kept) = component_flow_after(auditing("rolling_average"), &clean);
        assert_eq!(flow, None, "a followable record is the flow's end");
        assert!(!kept, "an audit is a read, not a fill");

        let finding = [audit_result(&[(
            "rolling_average",
            &["the device `SHT20` is not named by a driver"],
        )])];
        let (flow, kept) = component_flow_after(auditing("rolling_average"), &finding);
        assert_eq!(
            flow,
            auditing("rolling_average"),
            "a finding leaves the correction reachable"
        );
        assert!(!kept);
    }

    /// A fill of a **different** component is not this flow's completion: the session may hold more
    /// than one create's worth of work, and closing on the wrong edit would drop the guidance the
    /// next turn still needs.
    #[test]
    fn a_fill_of_another_component_leaves_the_flow_open() {
        let other = [edit_result("sht20", true)];
        let (flow, kept_fill) = component_flow_after(filling("rolling_average"), &other);
        assert_eq!(flow, filling("rolling_average"));
        assert!(!kept_fill);
    }

    /// The add → fill pair inside **one** turn: two rounds move the state twice, which is why the
    /// turn tracks it round by round instead of reading the results once at the end.
    #[test]
    fn the_add_and_the_fill_can_land_in_different_rounds_of_one_turn() {
        let (flow, kept) = component_flow_after(
            Some(ComponentFlow::Adding),
            &[add_result(
                "rolling_average",
                "library",
                "/tmp/lib-scratch",
                &["include/rolling_average.hpp"],
            )],
        );
        assert_eq!(
            flow,
            filling_at("rolling_average", "library", "/tmp/lib-scratch")
        );
        assert!(!kept);

        // The kept fill moves it on, carrying the identity the add reported — the audit is asked
        // about the library the add actually wrote into, not about the caller's `root`.
        let (flow, kept) = component_flow_after(flow, &[edit_result("rolling_average", true)]);
        assert_eq!(
            flow,
            auditing_at("rolling_average", "library", "/tmp/lib-scratch")
        );
        assert!(kept);

        // And the audit closes it.
        let (flow, _) = component_flow_after(flow, &[audit_result(&[("rolling_average", &[])])]);
        assert_eq!(flow, None);
    }

    /// The already-exists path: the add is refused because the component is there, the model fills
    /// it instead, and the create is complete — the user asked for a component and now has one with
    /// code that passed its gate.
    ///
    /// It closes rather than moving to `Auditing`, and that is deliberate: the edit's result names
    /// the component but not the **library** it resolved, and an audit asked about a guessed root
    /// reads the wrong store. Ordinary chat can still ask for it by name; the flow must not invent a
    /// root to ask it with.
    #[test]
    fn a_kept_fill_during_adding_completes_the_create() {
        let (flow, kept) = component_flow_after(
            Some(ComponentFlow::Adding),
            &[edit_result("rolling_average", true)],
        );
        assert_eq!(flow, None);
        assert!(kept);
    }

    /// An audit of the **whole library** names every component, so only the entry that names this
    /// flow's component is evidence. The top-level `problems` is a count: closing on it would end
    /// this flow on somebody else's finding.
    #[test]
    fn an_audit_is_only_evidence_for_the_component_it_names() {
        let others = [audit_result(&[
            ("sht20", &["the device is not a part's own document"]),
            ("rolling_average", &[]),
        ])];
        let (flow, _) = component_flow_after(auditing("rolling_average"), &others);
        assert_eq!(flow, None, "this component's own entry is clean");

        // And the other way round: this component's entry carries the finding while the others are
        // clean, so the top-level count would have closed the flow.
        let own = [audit_result(&[
            (
                "rolling_average",
                &["the kind `library` is not the manifest's"],
            ),
            ("sht20", &[]),
        ])];
        let (flow, _) = component_flow_after(auditing("rolling_average"), &own);
        assert_eq!(flow, auditing("rolling_average"));

        // An answer that never mentions it — or an error — is not evidence at all.
        let elsewhere = [audit_result(&[("sht20", &[])])];
        let (flow, _) = component_flow_after(auditing("rolling_average"), &elsewhere);
        assert_eq!(flow, auditing("rolling_average"));

        let error = [serde_json::json!({
            "tool_call_id": "call_audit",
            "tool_name": "idf_component_audit",
            "result": { "error": "idf_component_audit: the graph could not be read" }
        })];
        let (flow, _) = component_flow_after(auditing("rolling_average"), &error);
        assert_eq!(flow, auditing("rolling_average"));
    }

    /// A provenance answer names a component by its **ident**, not by the name the add reported, so
    /// the comparison is made on idents: `SHT-20` and `sht_20` are one component, and an answer
    /// about one is an answer about the other.
    #[test]
    fn the_audits_identity_is_the_ident_the_tree_uses() {
        let clean = [audit_result(&[("sht_20", &[])])];
        let (flow, _) = component_flow_after(
            Some(ComponentFlow::Auditing {
                name: "SHT-20".to_string(),
                kind: "driver".to_string(),
                root: "/tmp/lib".to_string(),
            }),
            &clean,
        );
        assert_eq!(flow, None);
    }

    /// The correction is the other ending: `repaired` and `clean` both land, a refusal writes
    /// nothing and leaves the reason in the result, so the flow stays open for the sentence that
    /// answers it.
    #[test]
    fn a_repair_ends_the_flow_unless_it_refuses() {
        let (flow, _) = component_flow_after(
            auditing("rolling_average"),
            &[repair_result("rolling_average", "repaired")],
        );
        assert_eq!(flow, None, "the correction landed");

        let (flow, _) = component_flow_after(
            auditing("rolling_average"),
            &[repair_result("rolling_average", "clean")],
        );
        assert_eq!(flow, None, "there was nothing to correct");

        let (flow, _) = component_flow_after(
            auditing("rolling_average"),
            &[repair_result("rolling_average", "refused")],
        );
        assert_eq!(
            flow,
            auditing("rolling_average"),
            "a refusal writes nothing, and its reason is what the next sentence answers"
        );
    }
}
