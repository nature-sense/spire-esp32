// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! System-level tests: the **real** actors, wired the way the app wires them.
//!
//! The flow unit tests prove each flow's *decisions*; `modify_code_llm_tests` proves one
//! flow's plumbing with the model replaced. These go a layer further: the knowledge graph,
//! the build manager and the tool registry are the real ones, spawned as `ffi.rs` spawns
//! them. So a failure here means the *wiring* is wrong — a tool that is not registered, a
//! request that reaches a mock — rather than a flow's logic.

mod common;

use common::{fake_llm, fake_llm_scripted, mock_sender};
use spire_actor::registry::ServiceRegistry;
use spire_actor::{Actor, ActorSystem};
use spire_core::modules::{FilesystemMessage, FilesystemModule};
use spire_core::subsystems::graph::memory_graph::{MemoryGraphActor, MemoryGraphMessage};
use spire_esp32::actors::coordinator::CAPTURE_TOOL_ROUNDS;
use spire_esp32::actors::platform_tools::{
    board_capture_intent, chip_capture_intent, component_create_intent,
};
use spire_esp32::actors::startup_phases::seed_intents;
use spire_esp32::actors::{
    build_default_registry, register_platform_reload, BuildManagerActor, BuildManagerMessage,
    ChatActor, CoordinatorActor, CoordinatorMessage, FfiSharedState, LlmActor, LlmConfig,
    LlmRoleConfigs, McpClientActor, ProjectAnalyzerActor, ProjectAnalyzerMessage,
    ProjectQueryMessage, SystemActor, ToolRouterActor, ToolsActor,
};
use spire_esp32::build::{BuildModuleMessage, CmakeBuildModule, IdfBuildModule};
use spire_esp32::subsystems::planning::IntentRouterActor;
use spire_esp32::subsystems::project::project_creation::{
    ProjectCreationActor, ProjectCreationMessage,
};
use tokio::sync::mpsc;

/// The app's actor graph, minus what a headless run cannot have (the IDE transport, live
/// MCP servers, the plan orchestrator).
struct System {
    coord: mpsc::Sender<CoordinatorMessage>,
    /// The **knowledge graph** the coordinator reads platforms and capabilities from, exposed so a
    /// test can seed it through the real `BootstrapPlatforms` writer the app uses at startup.
    graph: mpsc::Sender<MemoryGraphMessage>,
    /// Kept alive for the tests that initialise the graph on disk (the intent-router wiring):
    /// dropping the `TempDir` mid-test would take the intent nodes with it.
    _graph_dir: Option<tempfile::TempDir>,
}

impl System {
    /// Send one request and wait for the coordinator's answer — the same envelope the UI
    /// sends, so anything reachable here is reachable from the app.
    async fn call(&self, method: &str, params: serde_json::Value) -> serde_json::Value {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.coord
            .send(CoordinatorMessage::HandleRequest {
                method: method.to_string(),
                params,
                response_tx: tx,
            })
            .await
            .unwrap();
        rx.await.unwrap()
    }

    /// Call an in-process tool, exactly as the UI does.
    async fn tool(&self, tool: &str, args: serde_json::Value) -> serde_json::Value {
        self.call(
            "tools/call",
            serde_json::json!({ "tool": tool, "args": args }),
        )
        .await
    }
}

/// Spawn a build module and return its sender — `ffi.rs` keeps this private, so the
/// harness keeps its own copy (a handful of lines, and the system test fails loudly if the
/// handshake ever changes).
fn spawn_module<A: Actor>(actor: A) -> mpsc::Sender<A::Message> {
    let (tx, rx) = mpsc::channel::<A::Message>(32);
    actor.spawn(rx);
    tx
}

/// Ask a module what it can do, then register it with the build manager.
///
/// Without this the manager has an **empty router** (`router: HashMap::new()`), and answers
/// "No known build config" for a project it ought to recognise — because it has no module
/// with which to recognise it.
async fn register_build_module(
    cap_name: &str,
    module_tx: mpsc::Sender<BuildModuleMessage>,
    bm_tx: &mpsc::Sender<BuildManagerMessage>,
) {
    let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
    let _ = module_tx
        .send(BuildModuleMessage::DescribeCapabilities { reply_to: reply_tx })
        .await;
    let capability = reply_rx
        .await
        .unwrap_or_else(|_| panic!("module '{cap_name}' did not describe its capabilities"));
    let _ = bm_tx
        .send(BuildManagerMessage::AddModule {
            capability,
            module_tx,
        })
        .await;
}

/// The harness with the model replaced: same wiring, a scripted endpoint.
async fn system(llm_url: &str) -> System {
    system_with_llm(
        LlmRoleConfigs::all_from(LlmConfig {
            api_url: llm_url.to_string(),
            api_key: "test-key".to_string(),
            ..LlmConfig::default()
        }),
        false,
    )
    .await
}

/// The same harness with the **real intent router** and the foundation authoring intents —
/// the set `ffi.rs` starts at boot. Without them the coordinator never learns it is in a flow:
/// no guidance, no narrowed tool surface, and a test that cannot see the difference.
///
/// All three are seeded rather than only the one a test is about, because that is what the app
/// does: the patterns do not overlap, so a prompt still lands in exactly one flow, and a test that
/// seeded one intent would not catch a collision the app would have.
async fn system_with_capture_intent(llm_url: &str) -> System {
    system_with_llm(
        LlmRoleConfigs::all_from(LlmConfig {
            api_url: llm_url.to_string(),
            api_key: "test-key".to_string(),
            ..LlmConfig::default()
        }),
        true,
    )
    .await
}

/// The same system, with whatever LLM profile entries the caller supplies —
/// including the REAL ones from the app's own store
/// (`~/.spire/<app>/llm-profiles.json`; `SPIRE_APP_NAME=spire-esp32` when running
/// a *test* binary, which is not named `spire-esp32`). That is how the live-model
/// tests reach DeepSeek without a key ever appearing in this file:
/// `resolve_llm_configs()` is the same loader the app calls at startup
/// (startup_phases.rs), so the test sees exactly what the app sees — one entry
/// per role, each with its own endpoint, key and model.
async fn system_with_llm(configs: LlmRoleConfigs, capture_intent: bool) -> System {
    let system = ActorSystem::new();

    // Real, because these two are what the Spine actually talks to: the graph the
    // diagnostics are read from, and the build manager that writes them.
    let (memory_graph_tx, _) = system.spawn(MemoryGraphActor::new());
    // A capture test needs the router the app starts (`ffi.rs`) **and** the foundation intent in
    // the graph the router reads. Seeded into a disk-backed graph, exactly as the app seeds it;
    // the temp dir is owned by `System` so the nodes outlive this function.
    let mut graph_dir = None;
    let intent_router_tx = if capture_intent {
        let dir = tempfile::tempdir().expect("temp graph dir for the intent router");
        let (init_tx, init_rx) = tokio::sync::oneshot::channel();
        memory_graph_tx
            .send(MemoryGraphMessage::InitializeInMemory {
                data_dir: dir.path().to_path_buf(),
                reply_to: init_tx,
            })
            .await
            .expect("initialise the intent graph");
        init_rx
            .await
            .expect("initialise the intent graph: reply")
            .expect("initialise the intent graph: ok");
        seed_intents(
            &memory_graph_tx,
            &[
                board_capture_intent(),
                chip_capture_intent(),
                component_create_intent(),
            ],
        )
        .await
        .expect("seed the foundation intents");
        graph_dir = Some(dir);
        let (tx, _) = system.spawn(IntentRouterActor::new(memory_graph_tx.clone()));
        tx
    } else {
        mock_sender()
    };
    let (bm_tx, _) = system.spawn(BuildManagerActor::new(memory_graph_tx.clone()));

    let (chat_tx, _) = system.spawn(ChatActor::new());
    let (mcp_tx, _) = system.spawn(McpClientActor::new());
    // Read before the config moves into the LLM actor, and kept for the creation actor below.
    let has_llm_key = !configs.base.api_key.is_empty();
    let (llm_tx, _) = system.spawn(LlmActor::new(configs));
    let (system_tx, _) = system.spawn(SystemActor::new());
    let creation_mcp_tx = mcp_tx.clone();
    let creation_llm_tx = llm_tx.clone();

    // The REAL tool registry: this is what `tools/call` resolves against, so a tool that
    // is not reachable from here is a tool the UI cannot call.
    let project_query_tx = mock_sender();
    let tool_registry = build_default_registry(
        mock_sender(),
        project_query_tx.clone(),
        Some(mock_sender()),
        Some(mock_sender()),
        Some(mock_sender()),
        Some(mock_sender()),
        mock_sender(),
        mock_sender(),
        mock_sender(),
        mock_sender(),
        mock_sender(),
        bm_tx.clone(),
        mock_sender(),
    )
    .await
    .expect("build the tool registry");
    // `platforms/reload` is registered against the graph, not inside `build_default_registry`
    // (`ffi.rs:649` does the same). Without it the capture loop's last step is missing from the
    // harness — and from what the model is offered.
    register_platform_reload(&tool_registry, memory_graph_tx.clone())
        .expect("register platforms/reload");

    let (tool_router_tx, _) = system.spawn(ToolRouterActor::new(tool_registry, mcp_tx.clone()));
    let (tools_tx, _) = system.spawn(ToolsActor::new(tool_router_tx.clone()));

    let (coord_tx, _) = system.spawn(CoordinatorActor::new(
        chat_tx,
        tools_tx,
        mcp_tx,
        llm_tx,
        system_tx,
        memory_graph_tx.clone(),
        project_query_tx.clone(),
        intent_router_tx,
        tool_router_tx,
        mock_sender(),
        mock_sender(),
    ));

    // ── The FFI dispatch deps ──
    // The analysis and project handlers resolve their actors from a REGISTRY, not from
    // constructor arguments, and answer "FFI dispatch deps not attached" without it. The
    // app attaches this at init (ffi.rs:779); a headless run has to attach it the same way.
    // Getting this wrong is invisible until a handler is called, which is exactly the kind
    // of gap these tests exist to close.
    let registry = std::sync::Arc::new(ServiceRegistry::new());
    let (project_analyzer_tx, _) = system.spawn(ProjectAnalyzerActor::new());
    let _ = registry.register::<ProjectAnalyzerMessage>("project.analyzer", project_analyzer_tx);
    let _ = registry
        .register::<spire_esp32::actors::BuildManagerMessage>("build.manager", bm_tx.clone());
    let _ = registry.register::<MemoryGraphMessage>("memory_graph", memory_graph_tx.clone());
    let _ = registry.register::<MemoryGraphMessage>("knowledge_graph", memory_graph_tx.clone());
    let _ = registry.register::<ProjectQueryMessage>("project.query", project_query_tx);
    // The **creation actor** and the filesystem it writes through. Without these, every
    // `createProject/*` request answers "lost: channel closed" — the registry has nothing under
    // `project_creation`, the dummy sender swallows the request and the reply channel drops. That is
    // what a creation run discovers and unit tests cannot: the flows are the flows, and the *wiring*
    // is what makes them reachable.
    let fs_tx = spawn_module(FilesystemModule::new());
    let _ = registry.register::<FilesystemMessage>("filesystem", fs_tx.clone());
    let mut project_creation =
        ProjectCreationActor::new(fs_tx.clone(), bm_tx.clone(), creation_mcp_tx);
    if has_llm_key {
        project_creation.set_llm(creation_llm_tx);
    }
    project_creation.set_memory_graph(memory_graph_tx.clone());
    let (project_creation_tx, _) = system.spawn(project_creation);
    let _ = registry
        .register::<ProjectCreationMessage>("project_creation", project_creation_tx.clone());
    // The language modules. The manager starts with an EMPTY router, so a project's build
    // system is recognised only once its module is registered — the step that made
    // `build_analyze` answer "No known build config". CMake is what this fixture needs; the
    // rest get registered as the scenarios widen.
    let cmake_tx = spawn_module(CmakeBuildModule::new());
    let _ = registry.register::<BuildModuleMessage>("build_module_cmake", cmake_tx.clone());
    register_build_module("cmake", cmake_tx, &bm_tx).await;
    // ESP-IDF, for the application-creation run: a scaffold is routed by the **config file** a module
    // claims, so without this the manager answers "no build module owns config file
    // 'sdkconfig.defaults'" and neither ESP-IDF project type can be created at all.
    let idf_tx = spawn_module(IdfBuildModule::new());
    let _ = registry.register::<BuildModuleMessage>("build_module_idf", idf_tx.clone());
    register_build_module("esp-idf", idf_tx, &bm_tx).await;
    let _ = coord_tx
        .send(CoordinatorMessage::SetFfiDeps {
            registry,
            state: Box::new(FfiSharedState {
                project_root: std::sync::Mutex::new(None),
                analysis: std::sync::Mutex::new(None),
                watcher_out_tx: mock_sender(),
            }),
        })
        .await;

    System {
        coord: coord_tx,
        graph: memory_graph_tx,
        _graph_dir: graph_dir,
    }
}

/// The two new flows are registered in the REAL registry, which is what lets the UI (and
/// the model) see them at all. A name handled by the coordinator but not registered is a
/// tool nobody can call.
#[tokio::test]
async fn the_registry_offers_the_new_flows() {
    let sys = system(&fake_llm(vec![])).await;
    let listed = sys
        .call("tools/list", serde_json::json!({}))
        .await
        .to_string();

    for tool in ["build_autofix", "modify_code"] {
        assert!(listed.contains(tool), "{tool} is not registered: {listed}");
    }
}

/// A build request reaches the REAL build manager, not a mock.
///
/// The distinction matters: with a mock the call quietly answers "ToolRouter actor
/// response error", and every flow above it reads that as "nothing is broken". Here the
/// manager answers for itself, refusing a directory it has no analysis for — the
/// difference between a test that runs the system and one that only looks like it does.
#[tokio::test]
async fn a_build_request_reaches_the_real_build_manager() {
    let tmp = tempfile::tempdir().unwrap();
    let sys = system(&fake_llm(vec![])).await;

    let reply = sys
        .tool(
            "build_build",
            serde_json::json!({ "path": tmp.path().to_string_lossy() }),
        )
        .await
        .to_string();

    assert!(
        !reply.contains("ToolRouter actor response error"),
        "the call never reached the build manager: {reply}"
    );
    assert!(
        reply.to_lowercase().contains("analy"),
        "the manager should refuse a directory it has not analysed: {reply}"
    );
}

/// `modify/code` is dispatched and reaches its own guard: asked for nothing, it says so
/// rather than silently succeeding. End-to-end proof that this session's dispatch is live.
#[tokio::test]
async fn modify_code_is_dispatched_and_refuses_an_empty_request() {
    let sys = system(&fake_llm(vec![])).await;
    let reply = sys.tool("modify_code", serde_json::json!({})).await;

    assert_eq!(reply["success"], serde_json::json!(false), "{reply}");
    assert!(
        reply["error"]
            .as_str()
            .unwrap_or_default()
            .contains("'path' and 'prompt'"),
        "the handler's own guard should answer: {reply}"
    );
}

/// A minimal CMake C++ project, configured for a native build in `build`.
///
/// The fixture sets the build directory up with the real toolchain and then hands over, so
/// what the tests exercise is the *workflow* (analyse → build → fix) rather than the
/// project's own discovery rules.
///
/// **Ninja, not Make**, deliberately: a flow writes a rewrite and rebuilds immediately, and
/// Make's second-granularity timestamps can then decide the object is still current — the
/// injected defect would look like a passing build. Ninja's nanosecond timestamps see the
/// write. ESP-IDF requires ninja anyway, so it is not a new tool for this tree.
fn cmake_project(source: &str) -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(
        tmp.path().join("CMakeLists.txt"),
        "cmake_minimum_required(VERSION 3.16)\n\
         project(spine-fixture CXX)\n\
         add_executable(fixture main.cpp)\n",
    )
    .unwrap();
    std::fs::write(tmp.path().join("main.cpp"), source).unwrap();

    let out = std::process::Command::new("cmake")
        .args([
            "-G",
            "Ninja",
            "-S",
            ".",
            "-B",
            "build",
            "-DCMAKE_BUILD_TYPE=Debug",
        ])
        .current_dir(tmp.path())
        .output()
        .expect("cmake (with ninja) must be installed for the system tests");
    assert!(
        out.status.success(),
        "cmake configure failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    tmp
}

/// The floor for everything above it: a real C++ project compiles through the real
/// toolchain, along the same path the app uses.
///
/// If this fails, no "Fix & Verify fixed a bug" test built on top of it would mean
/// anything — the failure would be the harness, not the flow.
///
/// The order matters, and none of it is discoverable from a unit test: `project/open` (the
/// handlers resolve against the root it remembers) → `AnalyzeProject` → `build_analyze`
/// (the build manager keeps its OWN analysis, separate from the project one) → `build_build`.
/// The build modules must be registered too, or the manager has no router to recognise a
/// project with.
#[tokio::test]
async fn a_real_cpp_project_analyses_and_builds() {
    let tmp = cmake_project("int main() { return 0; }\n");
    let path = tmp.path().to_string_lossy().to_string();
    let sys = system(&fake_llm(vec![])).await;

    // The app's own order: OPEN the project first — the handlers resolve against the root
    // that `project/open` remembers — and then analyse it.
    let opened = sys
        .call("project/open", serde_json::json!({ "root": path }))
        .await;
    assert!(
        !opened.to_string().contains("\"error\""),
        "project/open failed: {opened}"
    );

    let analysed = sys
        .call("AnalyzeProject", serde_json::json!({ "path": path }))
        .await;
    assert!(
        !analysed.to_string().contains("\"error\""),
        "analysis failed: {analysed}"
    );

    // The build manager keeps its OWN analysis (populated by `build_analyze`), separate
    // from the project analysis the coordinator holds. Building without it answers "No
    // stored analysis" — a real ordering requirement, and exactly the sort of thing a
    // system test finds and a unit test cannot.
    let build_analysis = sys
        .tool("build_analyze", serde_json::json!({ "path": path }))
        .await;
    assert!(
        !build_analysis.to_string().contains("\"error\""),
        "build_analyze failed: {build_analysis}"
    );

    let built = sys
        .tool(
            "build_build",
            serde_json::json!({ "path": path, "platform": "host" }),
        )
        .await;
    assert_eq!(
        built["success"],
        serde_json::json!(true),
        "the fixture must build before anything is built on it: {built}"
    );
}

/// `modify/code` at system level: a prompt in the user's words, a scripted plan, and a real
/// verification against a real compiler.
///
/// The preamble is the same one Fix & Verify needed — which is the point of widening here:
/// it shows the harness generalises to a second flow rather than being fitted to one.
#[tokio::test]
async fn modify_code_applies_a_prompted_change_and_keeps_it() {
    let tmp = cmake_project("int main() { return 0; }\n");
    let path = tmp.path().to_string_lossy().to_string();
    let source = tmp.path().join("main.cpp");
    let name = source.to_string_lossy().to_string();
    let rewritten = "int main() { return 42; }";

    // The two answers `plan` needs, in order: which files to touch, then the rewrite.
    let sys = system(&fake_llm(vec![
        name.clone(),
        format!("```cpp\n{rewritten}\n```\n"),
    ]))
    .await;

    sys.call("project/open", serde_json::json!({ "root": path }))
        .await;
    sys.call("AnalyzeProject", serde_json::json!({ "path": path }))
        .await;
    sys.tool("build_analyze", serde_json::json!({ "path": path }))
        .await;

    let report = sys
        .tool(
            "modify_code",
            serde_json::json!({
                "path": path,
                "prompt": "make main return 42",
                "platform": "host",
                "scope": [name.clone()],
            }),
        )
        .await;

    assert_eq!(report["success"], serde_json::json!(true), "{report}");
    assert_eq!(
        report["files_changed"],
        serde_json::json!([name]),
        "the file the model named should be the one changed: {report}"
    );
    let written = std::fs::read_to_string(&source).unwrap();
    assert!(
        written.contains(rewritten),
        "the rewrite has to be on disk, not just in the report: {written:?}"
    );
}

/// The Spine's other half: a change that makes the project **worse** is rolled back, and the
/// file is left exactly as it was.
///
/// The rewrite parses — so the structural check passes it through — but it does not compile,
/// which is precisely the case the build-verification step exists to catch.
#[tokio::test]
async fn modify_code_rolls_back_a_change_that_breaks_the_build() {
    let original = "int main() { return 0; }\n";
    let tmp = cmake_project(original);
    let path = tmp.path().to_string_lossy().to_string();
    let source = tmp.path().join("main.cpp");
    let name = source.to_string_lossy().to_string();

    let sys = system(&fake_llm(vec![
        name.clone(),
        "```cpp\nint main() { return undefined_function(); }\n```\n".to_string(),
    ]))
    .await;

    sys.call("project/open", serde_json::json!({ "root": path }))
        .await;
    sys.call("AnalyzeProject", serde_json::json!({ "path": path }))
        .await;
    sys.tool("build_analyze", serde_json::json!({ "path": path }))
        .await;

    let report = sys
        .tool(
            "modify_code",
            serde_json::json!({
                "path": path,
                "prompt": "break it",
                "platform": "host",
                "scope": [name.clone()],
            }),
        )
        .await;

    assert_eq!(report["success"], serde_json::json!(false), "{report}");
    assert_eq!(
        report["files_reverted"],
        serde_json::json!([name]),
        "the change should have been rolled back: {report}"
    );
    assert_eq!(
        std::fs::read_to_string(&source).unwrap(),
        original,
        "the original bytes must be back on disk"
    );
}

/// The Spine's core promise, at system level: a real defect, found by a real compiler, fixed,
/// verified against that compiler, and kept.
///
/// Only the model's *text* is replaced — the reply is scripted. Everything else is production
/// code: the real build manager compiles, the real graph holds the diagnostic, and the real
/// autofix loop proposes, applies, rebuilds and decides.
#[tokio::test]
async fn fix_and_verify_fixes_a_real_defect() {
    let fixed = "int main() { return 0; }\n";
    let tmp = cmake_project(fixed);
    let path = tmp.path().to_string_lossy().to_string();
    let source = tmp.path().join("main.cpp");

    // What the model will answer, scripted. It repeats if asked again, so a retry is harmless.
    let sys = system(&fake_llm(vec![format!("```cpp\n{fixed}```\n")])).await;

    // The baseline, in the order the system requires.
    sys.call("project/open", serde_json::json!({ "root": path }))
        .await;
    sys.call("AnalyzeProject", serde_json::json!({ "path": path }))
        .await;
    sys.tool("build_analyze", serde_json::json!({ "path": path }))
        .await;
    let clean = sys
        .tool(
            "build_build",
            serde_json::json!({ "path": path, "platform": "host" }),
        )
        .await;
    assert_eq!(clean["success"], serde_json::json!(true), "{clean}");

    // Break it for real: a brace the compiler will refuse.
    std::fs::write(&source, "int main( { return 0; }\n").unwrap();
    let broken = sys
        .tool(
            "build_build",
            serde_json::json!({ "path": path, "platform": "host" }),
        )
        .await;
    assert_ne!(
        broken["success"],
        serde_json::json!(true),
        "the injected defect must actually break the build, or nothing below means anything: \
         {broken}"
    );

    // Fix & Verify, end to end.
    let report = sys
        .tool(
            "build_autofix",
            serde_json::json!({ "path": path, "platform": "host" }),
        )
        .await;

    assert_eq!(report["success"], serde_json::json!(true), "{report}");
    // Not an exact count: a missing brace produces several g++ errors, so what matters is that
    // the run ends with none AND names what it fixed.
    let output = report["output"].as_str().unwrap_or_default();
    assert!(
        output.contains("→ 0"),
        "the run should end with no errors left: {report}"
    );
    assert!(
        output.contains("error fixes kept"),
        "and should say which files it fixed: {report}"
    );
    // `contains`, not equality: unwrapping the model's code fence trims the trailing newline,
    // and what matters is that the brace is back on disk.
    let written = std::fs::read_to_string(&source).unwrap();
    assert!(
        written.contains("int main() { return 0; }"),
        "the fix has to be on disk, not just in the report: {written:?}"
    );
}

// ─────────────────────────────────────────────────────────────────────────────────────
// The one question the deterministic tests cannot answer: does a REAL model fix a real defect?
//
// Everything else in this file holds the model's text constant, so the plumbing is on trial.
// This test inverts that: the plumbing is known good, and the model's QUALITY is the only
// variable left. It is gated twice — `#[ignore]` so a plain `cargo test` never spends money or
// network, and a runtime check so even `--ignored` skips cleanly with no key configured. The
// entries are read through `resolve_llm_configs()`, the same call the app makes at startup.
//
//     SPIRE_APP_NAME=spire-esp32 cargo test -p spire-esp32 --test system_flow_tests -- --ignored
// ─────────────────────────────────────────────────────────────────────────────────────
#[ignore = "live model: spends real API calls — run explicitly with `--ignored`"]
#[tokio::test]
async fn a_real_model_fixes_a_real_defect() {
    // ── The gate ──
    let configs = spire_core::config::resolve_llm_configs();
    if configs.base.api_key.is_empty() {
        eprintln!(
            "skipped: no api_key in {}\n             A test binary is not named `spire-esp32`, \
             so `SPIRE_APP_NAME=spire-esp32` is what points this at the app's own config dir.",
            spire_core::config::llm_profiles_path().display()
        );
        return;
    }
    eprintln!(
        "live model: {} at {}",
        configs.coding.model, configs.coding.api_url
    );

    let fixed = "int main() { return 0; }\n";
    let tmp = cmake_project(fixed);
    let path = tmp.path().to_string_lossy().to_string();
    let source = tmp.path().join("main.cpp");

    // The REAL config: real url, real key, real model. No scripted reply, no fake endpoint.
    let sys = system_with_llm(configs, false).await;

    // The baseline, in the order the system requires.
    sys.call("project/open", serde_json::json!({ "root": path }))
        .await;
    sys.call("AnalyzeProject", serde_json::json!({ "path": path }))
        .await;
    sys.tool("build_analyze", serde_json::json!({ "path": path }))
        .await;
    let clean = sys
        .tool(
            "build_build",
            serde_json::json!({ "path": path, "platform": "host" }),
        )
        .await;
    assert_eq!(
        clean["success"],
        serde_json::json!(true),
        "the fixture must build before anything is done to it: {clean}"
    );

    // Break it for real — the SAME defect the deterministic test uses, so the only difference
    // between the two runs is who does the fixing.
    std::fs::write(&source, "int main( { return 0; }\n").unwrap();
    let broken = sys
        .tool(
            "build_build",
            serde_json::json!({ "path": path, "platform": "host" }),
        )
        .await;
    assert_ne!(
        broken["success"],
        serde_json::json!(true),
        "the defect must actually break the build, or the fix below proves nothing: {broken}"
    );

    // Fix & Verify with the real model in the loop. The timeout is a guard, not an expectation:
    // a reasoning model answering several diagnostics is slow, and a hung call should read as
    // "the network or the API", never as a defect in the flow.
    let report = tokio::time::timeout(
        std::time::Duration::from_secs(600),
        sys.tool(
            "build_autofix",
            serde_json::json!({ "path": path, "platform": "host" }),
        ),
    )
    .await
    .expect("the live model call timed out — network/API, not the flow");

    assert_eq!(
        report["success"],
        serde_json::json!(true),
        "the live model did not fix a one-brace defect: {report}"
    );
    // Structure, not text: the model may seat the brace differently or restructure the function,
    // and both are legitimate. What must hold is that the defect is gone from disk and the
    // project builds.
    let written = std::fs::read_to_string(&source).unwrap();
    assert!(
        !written.contains("int main( {"),
        "the defect is still on disk: {written:?}"
    );
    let rebuilt = sys
        .tool(
            "build_build",
            serde_json::json!({ "path": path, "platform": "host" }),
        )
        .await;
    assert_eq!(
        rebuilt["success"],
        serde_json::json!(true),
        "what the model wrote does not build: {rebuilt}"
    );
}

// ─────────────────────────────────────────────────────────────────────────────────────
// The **application-creation loop**, end to end, with a real model.
//
// Gated the same way the live fix run is: `#[ignore]` so a plain `cargo test` never spends money or
// network, and a runtime check so that even `--ignored` skips cleanly with no key configured. Two more
// gates, because this one needs a library to design against and a place to put a product:
//
//   SPIRE_LIVE_LIBRARY=<an ESP-IDF component library>   the library the application is built against
//   SPIRE_LIVE_WORKSPACE=<a directory to create in>     where the product is scaffolded
//   SPIRE_APP_NAME=spire-esp32                           so the loader finds the app's own config
//
//     SPIRE_APP_NAME=spire-esp32 SPIRE_LIVE_LIBRARY=~/spire-idf SPIRE_LIVE_WORKSPACE=/tmp/app-one \
//       cargo test -p spire-esp32 --test system_flow_tests -- --ignored --nocapture
//
// **The library is copied, never written to.** The copy is what the design reads its facts from and what
// the design is applied to, so a run leaves the original untouched and can be repeated.
// ─────────────────────────────────────────────────────────────────────────────────────
#[ignore = "live model: spends real DeepSeek calls — run explicitly with `--ignored`"]
#[tokio::test]
async fn a_real_model_designs_builds_and_fills_an_application() {
    use spire_esp32::build::application_spec::{validate, ApplicationSpec, UnitKind, UnitSource};

    // ── The gates ──
    let configs = spire_core::config::resolve_llm_configs();
    if configs.base.api_key.is_empty() {
        eprintln!(
            "skipped: no deepseek.api_key in {}\n             A test binary is not named `spire-esp32`, so `SPIRE_APP_NAME=spire-esp32` is what
             points this at the app's own config dir.",
            spire_core::config::llm_profiles_path().display()
        );
        return;
    }
    let Ok(library_source) = std::env::var("SPIRE_LIVE_LIBRARY") else {
        eprintln!("skipped: set SPIRE_LIVE_LIBRARY to a component library to design against");
        return;
    };
    let Ok(workspace) = std::env::var("SPIRE_LIVE_WORKSPACE") else {
        eprintln!("skipped: set SPIRE_LIVE_WORKSPACE to a directory to create the product in");
        return;
    };
    let workspace = std::path::PathBuf::from(workspace);
    std::fs::create_dir_all(&workspace).expect("create the workspace");

    // The library is copied: a run reads its facts and writes the design's components into the *copy*,
    // so the original is never touched and the run can be repeated.
    let library = workspace.join("library");
    let _ = std::fs::remove_dir_all(&library);
    copy_tree(std::path::Path::new(&library_source), &library);
    let manifest = std::fs::read_to_string(library.join("CMakeLists.txt")).expect("its manifest");
    assert!(
        spire_esp32::build::idf_projects::declares_library(&manifest),
        "{library_source} is not a component library"
    );
    eprintln!(
        "live: {} against {}, library {library_source} ({} components)",
        configs.planning.model,
        configs.planning.api_url,
        spire_esp32::build::idf_projects::component_names(&library).len()
    );

    let sys = system_with_llm(configs, false).await;

    // ── 1. The design ──
    // The composition a person wrote, read through the door a `composition.spire` uses: the worked
    // example, which names the SPS30 and the SHT20 as components this application has to grow and
    // `moving_average` as one the library already carries. What this run exercises live is the loop
    // *after* the design — apply, scaffold, fill, verify, build — against the real library and the real
    // model; the `description` below is carried through as the fill's goal, the words the units are
    // written from.
    let description = "A desktop air-quality meter on an M5Stack Core S3. It reads particulates \
                       (PM1/2.5/4/10) from an SPS30 and temperature/humidity from an SHT20, both on \
                       the internal I2C bus. It shows the current reading and a rolling average on the \
                       built-in screen, and lets me recalibrate from the touch screen. It samples about \
                       once a second and keeps working, with a warning, if one sensor is missing.";
    let designed = sys
        .call(
            "createProject/ParseComposition",
            serde_json::json!({
                "text": spire_esp32::build::application_spec::examples::PM25_METER,
                "name": "composition.spire",
            }),
        )
        .await;
    let spec: ApplicationSpec = serde_json::from_value(designed["spec"].clone())
        .unwrap_or_else(|e| panic!("the composition did not come back as a spec: {e}\n{designed}"));
    validate(&spec).expect("the parse door only returns a spec that passed the checks");
    eprintln!(
        "\n══ THE DESIGN READ FROM THE COMPOSITION ══\n{}\n",
        serde_json::to_string_pretty(&spec).unwrap_or_default()
    );

    // Structure, not judgement: a person reviews the composition above; this pins what the loop
    // depends on — the board that was asked for, and a design with something in it.
    assert_eq!(spec.board.chip, "esp32s3");
    assert_eq!(spec.board.bsp, "m5stack_core_s3");
    assert!(
        !spec.units.is_empty(),
        "a design with no units is not a design"
    );

    // ── 2. Apply the design: the library gains the components it asked to be written ──
    let applied = sys
        .tool(
            "idf_apply_design",
            serde_json::json!({
                "root": library.to_string_lossy(),
                "application": spec,
            }),
        )
        .await;
    eprintln!(
        "apply: {}",
        serde_json::to_string_pretty(&applied).unwrap_or_default()
    );
    let after = spire_esp32::build::idf_projects::component_names(&library);
    for unit in spec.units.iter().filter(|unit| {
        // A **published** component is a managed dependency: `main/idf_component.yml` resolves it, so
        // the library is not expected to have it.
        unit.kind == UnitKind::Component
            && !matches!(
                unit.source,
                Some(UnitSource::Existing) | Some(UnitSource::Published)
            )
    }) {
        let ident = unit.id.replace('-', "_");
        assert!(
            after.contains(&ident),
            "the design asked for `{ident}` and the library does not have it: {after:?}"
        );
        eprintln!(
            "  {ident}: {:?}",
            spire_esp32::build::idf_projects::component_kind(&library, &ident)
        );
    }

    // ── 3. Scaffold the application, from the same spec ──
    let app_root = workspace.join("pm25-meter");
    let _ = std::fs::remove_dir_all(&app_root);
    let scaffolded = sys
        .call(
            "createProject/Scaffold",
            serde_json::json!({
                "projectName": "pm25-meter",
                "rootDir": app_root.to_string_lossy(),
                "language": "C++",
                "structure": "idf_application",
                "embedded": true,
                "embeddedRoot": library.to_string_lossy(),
                "application": spec,
                // The loop, not the toolchain: a board build here would be about this machine.
                "verifyBackends": false,
            }),
        )
        .await;
    assert!(
        scaffolded.get("error").is_none(),
        "the application did not scaffold: {scaffolded}"
    );
    let cmake = std::fs::read_to_string(app_root.join("CMakeLists.txt")).expect("its manifest");
    let stated = spire_esp32::build::application_spec::declared_framework(&cmake);
    eprintln!("app: framework stated = {stated:?}");
    assert_eq!(
        stated,
        Ok(Some(spec.framework)),
        "the application states the framework it was designed in:\n{cmake}"
    );
    assert!(
        app_root
            .join(spire_esp32::build::idf_projects::APPLICATION_FILE)
            .is_file(),
        "and carries the decomposition the fill phase reads"
    );

    // ── 4. Fill: the model writes `main/` from the design it was given ──
    // The scaffold's answer *is* the contract the fill respects, so it is passed straight through
    // rather than reconstructed here.
    let filled = sys
        .call(
            "createProject/Fill",
            serde_json::json!({
                "goal": description,
                "rootDir": app_root.to_string_lossy(),
                "spec": scaffolded,
                "embeddedRoot": library.to_string_lossy(),
            }),
        )
        .await;
    assert!(
        filled.get("error").is_none(),
        "the fill leg failed: {filled}"
    );
    let plan = filled.get("plan").unwrap_or(&filled);
    let steps = plan
        .get("steps")
        .and_then(|steps| steps.as_array())
        .unwrap_or_else(|| panic!("the fill returned no plan: {filled}"));
    eprintln!("fill: {} steps", steps.len());
    let writes: Vec<serde_json::Value> = steps
        .iter()
        .filter(|step| {
            // The plan is serialized for the wire, so the step's type arrives as `stepType`.
            step.get("stepType").and_then(|t| t.as_str()) == Some("write_source_file")
                || step.get("step_type").and_then(|t| t.as_str()) == Some("write_source_file")
        })
        .cloned()
        .collect();
    assert!(
        !writes.is_empty(),
        "a fill that writes nothing is not a fill: {filled}"
    );
    assert!(
        writes.iter().any(|step| step["parameters"]["path"]
            .as_str()
            .is_some_and(|path| path.starts_with("main/"))),
        "the composition belongs in `main/`: {writes:?}"
    );

    // ── 5. Write what it planned, and say what it did not ──
    // The write steps only: the plan's parse and build gates are the app's to run (they need the ESP-IDF
    // toolchain and a chip target, and a build failure here would be about this machine, not the loop).
    let written = sys
        .call(
            "createProject/ExecutePlan",
            serde_json::json!({
                "rootDir": app_root.to_string_lossy(),
                "steps": writes,
            }),
        )
        .await;
    eprintln!(
        "executed: {}",
        serde_json::to_string_pretty(&written).unwrap_or_default()
    );
    let main_cpp = app_root.join("main/main.cpp");
    assert!(
        main_cpp.is_file(),
        "the plan said it would write `main/` and did not"
    );
    let body = std::fs::read_to_string(&main_cpp).unwrap_or_default();
    eprintln!(
        "\n══ main/main.cpp ({} bytes) ══\n{}\n",
        body.len(),
        body.chars().take(4000).collect::<String>()
    );

    // The design's units and devices have to be *in* what was written, not merely in the prompt:
    // what was filled is the application that was reviewed. Names are compared with separators stripped
    // and case folded — the design says `rolling_average` and C++ writes `RollingAverage`, and a test
    // that insisted on one of them would be testing the model's spelling rather than the loop.
    let mut composed = String::new();
    for entry in std::fs::read_dir(app_root.join("main")).expect("the source tree exists") {
        let path = entry.expect("an entry").path();
        if path.is_file() {
            composed.push_str(&std::fs::read_to_string(&path).unwrap_or_default());
        }
    }
    assert!(
        !composed.trim().is_empty(),
        "the fill wrote nothing into main/"
    );
    let folded = composed.to_lowercase().replace(['_', '-'], "");
    for unit in &spec.units {
        let designed_name = unit.id.to_lowercase().replace(['_', '-'], "");
        assert!(
            folded.contains(&designed_name),
            "`{}` was designed and `main/` does not name it",
            unit.id
        );
    }
    // **A stub is a boundary, not an API.** A component the design marked `stub` has a header that is a
    // shape and a `TODO` — nothing callable — so the composition has to leave its calls open rather than
    // invent them. The first live build failed on exactly that: `RollingAverage::push`, an initializer
    // the stub does not take, and a `uint8_t` address passed where a `BusHandle` is wanted. A `TODO`
    // where the call belongs is the shape that compiles, and the shape a person finishes after writing
    // the protocol. The scaffold writes one for the unopened bus into `main/board.hpp`, so `main/`
    // carries the open work of a stubbed design whether or not the fill restated it.
    if spec.units.iter().any(|unit| {
        unit.kind == spire_esp32::build::application_spec::UnitKind::Component
            && !matches!(
                unit.source,
                Some(spire_esp32::build::application_spec::UnitSource::Existing)
                    | Some(spire_esp32::build::application_spec::UnitSource::Published)
            )
    }) {
        assert!(
            composed.contains("TODO"),
            "every component in this design is a stub, so `main/` has an open protocol in it — and it \
             discloses none: no `TODO` anywhere, which is the file claiming the library is finished"
        );
    }
    // A device's address is the *application's* — the rule the whole component library rests on — so it
    // is in `main/`, which is where a reviewer looks for it. The address lives on the resource now, and
    // the scaffold writes each addressed device into `main/board.hpp` (`board::kSps30Address = 0x69`),
    // so the design's address reaches `main/` whether or not the fill passed it on.
    for resource in &spec.resources {
        if !resource.address.trim().is_empty() {
            assert!(
                composed.contains(&resource.address),
                "the design's device `{}` (at {}) did not reach the application",
                resource.name,
                resource.address
            );
        }
    }

    // ── 5. Is it the composition that was reviewed? ─────────────────────────────────────────────────
    //
    // Every assertion above passes for a `main/` that names each component and then writes **its own**:
    // a live run did exactly that — one flat FreeRTOS poll loop, `xTaskCreate`, and `class Sps30` /
    // `class Sht20` in `main/sensors.h` — and every name the design used was present. Naming a
    // component is not using it. The gate is what tells the two apart, so the loop ends on it rather
    // than on the file having been written.
    let verified = sys
        .call(
            "createProject/VerifyApplication",
            serde_json::json!({
                "rootDir": app_root.to_string_lossy(),
                "application": &spec,
            }),
        )
        .await;
    let gaps = verified["gaps"].as_array().cloned().unwrap_or_default();
    eprintln!(
        "verify: {} — {}",
        if gaps.is_empty() {
            "composed"
        } else {
            "NOT composed"
        },
        serde_json::to_string_pretty(&gaps).unwrap_or_default()
    );
    assert!(
        gaps.is_empty(),
        "the fill was handed the reviewed composition and did not write it:\n{}",
        serde_json::to_string_pretty(&gaps).unwrap_or_default()
    );

    // ── 5. And it is **built**, where this machine can ──────────────────────────────────────────────
    //
    // The scaffold's contract is a file **cmake reads**, and an assertion about a substring is not a
    // reader: four defects of this scaffold were invisible to every test in the suite — a leftover
    // `__FRAMEWORK_BLOCK__` line, an absolute library path concatenated onto the application's own, a
    // `SRCS` glob IDF takes literally, and no `REQUIRES` at all — and a real build found each one. What
    // this step does is put that reader *inside* the loop, so the model's composition is compiled by the
    // compiler and not by the person who opens the project.
    //
    // `SPIRE_LIVE_BUILD_COMMAND` is the whole environment contract: a shell command run **in the
    // application's directory** that builds it. Shelling out to a command rather than calling `idf.py`
    // is deliberate — this machine's `export.sh` is broken (an unsupported system ninja and a venv
    // activation error), so the command is a person's own working invocation. The gate says where it
    // looked when it cannot run, because a gate that skips silently looks exactly like a gate that
    // passed.
    match std::env::var("SPIRE_LIVE_BUILD_COMMAND") {
        Ok(command) => {
            // The **break**: the repair turn is the one part of this loop that only runs when something
            // is wrong, so the only deterministic way to test it is to make something wrong on purpose.
            // A failing `static_assert` appended to `main.cpp` is an error a whole-file rewrite removes —
            // and it is in the one directory the scaffold leaves open.
            let broke = std::env::var("SPIRE_LIVE_BREAK_BUILD").is_ok();
            if broke {
                let broken = app_root.join("main/main.cpp");
                let mut content = std::fs::read_to_string(&broken).unwrap_or_default();
                content.push_str(
                    "\n// Deliberate: this gate proves the repair turn runs.\n\
                     static_assert(sizeof(int) == 0, \"deliberate break\");\n",
                );
                std::fs::write(&broken, content).expect("the break is written");
                eprintln!("break: appended a failing static_assert to main/main.cpp");
            }

            let mut log = build(&app_root, &command);
            let mut errors = compiler_errors(&log);
            eprintln!(
                "\n══ THE BUILD — {} ══",
                if errors.is_empty() {
                    "passed"
                } else {
                    "failed"
                }
            );
            report_errors(&errors);

            // A build that failed is not an answer, so the loop repairs and rebuilds — **twice at
            // most**, because errors cascade: a syntax error hides every type error in the file it
            // broke, so the first pass fixes what the compiler could see and the second fixes what it
            // could see after that. The diagnostics are handed over *verbatim* — the compiler's own
            // lines, notes included, because the note that says what the compiler expected is usually
            // the whole repair — and the repair returns steps the caller executes through the same path
            // the fill's steps take, which is where the structural guard lives.
            for pass in 1..=2 {
                if errors.is_empty() {
                    break;
                }
                let repaired = sys
                    .call(
                        "createProject/RepairFromBuild",
                        serde_json::json!({
                            "rootDir": app_root.to_string_lossy(),
                            "diagnostics": log,
                            "spec": scaffolded,
                        }),
                    )
                    .await;
                let steps = repaired
                    .get("steps")
                    .and_then(|steps| steps.as_array())
                    .cloned()
                    .unwrap_or_default();
                eprintln!(
                    "\n══ THE REPAIR (pass {pass}) ══\n  {} step(s); {} refused; {} outside what a repair \
                     may touch",
                    steps.len(),
                    repaired
                        .get("refused")
                        .and_then(|v| v.as_array())
                        .map(Vec::len)
                        .unwrap_or(0),
                    repaired
                        .get("unrepaired")
                        .and_then(|v| v.as_array())
                        .map(Vec::len)
                        .unwrap_or(0),
                );
                for entry in repaired
                    .get("unrepaired")
                    .and_then(|v| v.as_array())
                    .into_iter()
                    .flatten()
                {
                    eprintln!("  not ours to fix: {}", entry.as_str().unwrap_or_default());
                }
                assert!(
                    repaired.get("error").is_none(),
                    "the repair leg failed: {repaired}"
                );
                // Nothing to rewrite means nothing will change on a rebuild, and re-asking the same
                // question about the same log is a loop with no exit.
                if steps.is_empty() {
                    break;
                }
                let applied = sys
                    .call(
                        "createProject/ExecutePlan",
                        serde_json::json!({
                            "rootDir": app_root.to_string_lossy(),
                            "steps": steps,
                        }),
                    )
                    .await;
                eprintln!(
                    "  applied: {}",
                    serde_json::to_string(&applied).unwrap_or_default()
                );
                log = build(&app_root, &command);
                errors = compiler_errors(&log);
                eprintln!(
                    "\n══ THE BUILD AFTER REPAIR {pass} — {} ══",
                    if errors.is_empty() { "passed" } else { "failed" }
                );
                report_errors(&errors);
            }
            // The one thing asserted about the *scaffold*: the application's **own** component reached
            // the compiler. That is its contract — a manifest that collects the sources, names the
            // framework's and the design's components and resolves the library — and it is exactly what
            // was broken while every other assertion in this suite passed.
            assert!(
                log.contains("esp-idf/main/CMakeFiles/__idf_main")
                    || log.contains("Project build complete"),
                "the application's own component never reached the compiler, so cmake did not accept \
                 what the scaffold wrote:\n{}",
                log.lines().rev().take(30).collect::<Vec<_>>().join("\n")
            );
            // And the one thing asserted about the **loop**: it ends with a build that passes. With the
            // deliberate break in place that is the repair's verdict and nothing else — the second build
            // cannot pass unless the rewrite removed the break. Without it, the compiler is judging the
            // model's composition, which is what the loop exists to have judged.
            assert!(
                errors.is_empty(),
                "the application did not build{}: the repair turn {} it. The compiler said:\n{}",
                if broke { " after a deliberate break" } else { "" },
                if broke { "did not fix" } else { "was not needed by" },
                errors.join("\n  ")
            );
        }
        Err(_) => eprintln!(
            "\nbuild: skipped — SPIRE_LIVE_BUILD_COMMAND was not set, so nothing built {}. It is the \
             command that builds in the application's directory (e.g. `. ~/esp/esp-idf/export.sh; idf.py \
             build`).",
            app_root.display()
        ),
    }

    eprintln!(
        "\n✓ the loop ran: designed → applied → scaffolded → filled → built, at {}",
        workspace.display()
    );
}

// ─────────────────────────────────────────────────────────────────────────────────────
// **Recreate an application, in place, from the composition a person already wrote.**
//
// The live run above designs from a worked example. This one takes a `composition.spire` a person
// reviewed — the SEN66 reader's, the file that produced the real project — and runs the same loop
// against a project directory that must not exist yet: parse → apply → scaffold → fill → execute →
// verify → (build). It is the door `createProject/ParseComposition` opens, end to end, with a real
// model — and the reason `main/board.hpp` exists: the address the design states (`0x6B`) has to
// reach `main/` whether or not the model remembers to write it.
//
//   SPIRE_LIVE_COMPOSITION=<composition.spire>   the design to recreate from
//   SPIRE_LIVE_LIBRARY=<component library>        the library it is built against (read, never written)
//   SPIRE_LIVE_PROJECT=<application dir>          where the application is created (must not exist)
//   SPIRE_LIVE_PROJECT_NAME=<name>                the project name (default: the directory's name)
//   SPIRE_LIVE_BUILD_COMMAND=<cmd>                optional: builds in the project directory
//   SPIRE_APP_NAME=spire-esp32                     so the loader finds the app's own config
//
// The library is copied before `idf_apply_design` runs, so the original is never written to; the
// scaffold's `embeddedRoot` still names the **real** library, so the project it creates is built
// against the real path and not the throwaway copy.
// ─────────────────────────────────────────────────────────────────────────────────────
#[ignore = "live model: spends real API calls and writes a real project — run explicitly with `--ignored`"]
#[tokio::test]
async fn a_reviewed_composition_recreates_an_application_in_place() {
    use spire_esp32::build::application_spec::{validate, ApplicationSpec};

    // ── The gates ──
    let configs = spire_core::config::resolve_llm_configs();
    if configs.base.api_key.is_empty() {
        eprintln!(
            "skipped: no api_key in {}",
            spire_core::config::llm_profiles_path().display()
        );
        return;
    }
    let Ok(composition_path) = std::env::var("SPIRE_LIVE_COMPOSITION") else {
        eprintln!("skipped: set SPIRE_LIVE_COMPOSITION to a composition.spire to recreate from");
        return;
    };
    let Ok(library_source) = std::env::var("SPIRE_LIVE_LIBRARY") else {
        eprintln!("skipped: set SPIRE_LIVE_LIBRARY to a component library to build against");
        return;
    };
    let Ok(project_dir) = std::env::var("SPIRE_LIVE_PROJECT") else {
        eprintln!("skipped: set SPIRE_LIVE_PROJECT to where the application should be created");
        return;
    };
    let project_dir = std::path::PathBuf::from(project_dir);
    let project_name = std::env::var("SPIRE_LIVE_PROJECT_NAME").unwrap_or_else(|_| {
        project_dir
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("application")
            .to_string()
    });
    assert!(
        !project_dir.exists(),
        "{} already exists — a recreate is in place, so move the old tree aside first",
        project_dir.display()
    );
    assert!(
        std::path::Path::new(&library_source).is_dir(),
        "{library_source} is not a library directory"
    );
    eprintln!(
        "live: {} — recreating `{}` from {}",
        configs.planning.model, project_name, composition_path
    );

    let text = std::fs::read_to_string(&composition_path).expect("the composition is readable");
    let sys = system_with_llm(configs, false).await;

    // ── 1. Read the composition through the door a person's own file uses ──
    let parsed = sys
        .call(
            "createProject/ParseComposition",
            serde_json::json!({ "text": text, "name": "composition.spire" }),
        )
        .await;
    let spec: ApplicationSpec = serde_json::from_value(parsed["spec"].clone())
        .unwrap_or_else(|e| panic!("the composition did not come back as a spec: {e}\n{parsed}"));
    validate(&spec).expect("the parse door only returns a spec that passed the checks");
    eprintln!(
        "\n══ THE DESIGN READ FROM THE COMPOSITION ══\n{}\n",
        serde_json::to_string_pretty(&spec).unwrap_or_default()
    );

    // ── 2. Apply the design to a **copy** of the library, so the library is never written to ──
    let library = std::env::temp_dir().join(format!("spire-live-library-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&library);
    copy_tree(std::path::Path::new(&library_source), &library);
    let applied = sys
        .tool(
            "idf_apply_design",
            serde_json::json!({ "root": library.to_string_lossy(), "application": spec }),
        )
        .await;
    eprintln!(
        "apply: {}",
        serde_json::to_string_pretty(&applied).unwrap_or_default()
    );
    assert!(
        applied
            .get("errors")
            .and_then(|errors| errors.as_array())
            .map_or(true, |errors| errors.is_empty()),
        "the design did not apply cleanly: {applied}"
    );

    // ── 3. Scaffold the application, from the same spec, into the real place ──
    if let Some(parent) = project_dir.parent() {
        std::fs::create_dir_all(parent).expect("create the project's parent directory");
    }
    let scaffolded = sys
        .call(
            "createProject/Scaffold",
            serde_json::json!({
                "projectName": project_name,
                "rootDir": project_dir.to_string_lossy(),
                "language": "C++",
                "structure": "idf_application",
                "embedded": true,
                // The project is built against the **real** library, so it names the real path; the
                // copy above existed only so `idf_apply_design` never wrote to the original.
                "embeddedRoot": library_source,
                "application": spec,
                "verifyBackends": false,
            }),
        )
        .await;
    assert!(
        scaffolded.get("error").is_none(),
        "the application did not scaffold: {scaffolded}"
    );

    // The board facts are **the scaffold's**, not the fill's: the address the design states is in
    // `main/board.hpp` before a model has written a line — and the `TODO` that opens the bus with it.
    let board = std::fs::read_to_string(project_dir.join("main/board.hpp"))
        .expect("the scaffold writes main/board.hpp from the design's addresses");
    eprintln!("\n══ main/board.hpp ══\n{board}\n");
    assert!(board.contains("namespace board {"), "{board}");
    assert!(board.contains("TODO: open each bus"), "{board}");
    for resource in spec
        .resources
        .iter()
        .filter(|resource| !resource.address.trim().is_empty())
    {
        assert!(
            board.contains(resource.address.trim()),
            "the design states `{}` at {} and `main/board.hpp` does not: {board}",
            resource.name,
            resource.address
        );
    }

    // ── 4. Fill: the model writes `main/` and the actors from the design it was given ──
    let filled = sys
        .call(
            "createProject/Fill",
            serde_json::json!({
                "goal": spec.description,
                "rootDir": project_dir.to_string_lossy(),
                "spec": scaffolded,
                "embeddedRoot": library_source,
            }),
        )
        .await;
    assert!(
        filled.get("error").is_none(),
        "the fill leg failed: {filled}"
    );
    let steps = filled
        .get("plan")
        .unwrap_or(&filled)
        .get("steps")
        .and_then(|steps| steps.as_array())
        .unwrap_or_else(|| panic!("the fill returned no plan: {filled}"));
    eprintln!("fill: {} steps", steps.len());
    let writes: Vec<serde_json::Value> = steps
        .iter()
        .filter(|step| {
            step.get("stepType").and_then(|t| t.as_str()) == Some("write_source_file")
                || step.get("step_type").and_then(|t| t.as_str()) == Some("write_source_file")
        })
        .cloned()
        .collect();
    assert!(
        !writes.is_empty(),
        "a fill that writes nothing is not a fill: {filled}"
    );

    // ── 5. Write what it planned ──
    let written = sys
        .call(
            "createProject/ExecutePlan",
            serde_json::json!({
                "rootDir": project_dir.to_string_lossy(),
                "steps": writes,
            }),
        )
        .await;
    eprintln!(
        "executed: {}",
        serde_json::to_string_pretty(&written).unwrap_or_default()
    );
    let main_cpp = project_dir.join("main/main.cpp");
    assert!(
        main_cpp.is_file(),
        "the plan said it would write `main/` and did not"
    );
    eprintln!(
        "\n══ main/main.cpp ({} bytes) ══\n{}\n",
        std::fs::metadata(&main_cpp).map(|m| m.len()).unwrap_or(0),
        std::fs::read_to_string(&main_cpp).unwrap_or_default()
    );

    // ── 6. Is it the composition that was reviewed? ──
    let verified = sys
        .call(
            "createProject/VerifyApplication",
            serde_json::json!({
                "rootDir": project_dir.to_string_lossy(),
                "application": &spec,
            }),
        )
        .await;
    let gaps = verified["gaps"].as_array().cloned().unwrap_or_default();
    eprintln!(
        "verify: {} — {}",
        if gaps.is_empty() {
            "composed"
        } else {
            "NOT composed"
        },
        serde_json::to_string_pretty(&gaps).unwrap_or_default()
    );
    assert!(
        gaps.is_empty(),
        "the fill was handed the reviewed composition and did not write it:\n{}",
        serde_json::to_string_pretty(&gaps).unwrap_or_default()
    );

    // ── 7. Build it, where this machine can — and repair it if it does not ──
    //
    // The build is inside the loop here for the same reason it is in the design run: a scaffold and a
    // fill are only correct if a **compiler** reads them, and the first build is what finds what the
    // fill got wrong. The repair turn is handed the compiler's own lines (notes included) and proposes
    // the write through the same `createProject/ExecutePlan` door the fill's steps take, and the second
    // build is the verdict. Two passes at most, because errors cascade: a syntax error hides the type
    // errors behind it, so the second pass judges what the first could not see.
    match std::env::var("SPIRE_LIVE_BUILD_COMMAND") {
        Ok(command) => {
            let mut log = build(&project_dir, &command);
            let mut errors = compiler_errors(&log);
            eprintln!(
                "\n══ THE BUILD — {} ══",
                if errors.is_empty() { "passed" } else { "failed" }
            );
            report_errors(&errors);

            for pass in 1..=2 {
                if errors.is_empty() {
                    break;
                }
                let repaired = sys
                    .call(
                        "createProject/RepairFromBuild",
                        serde_json::json!({
                            "rootDir": project_dir.to_string_lossy(),
                            "diagnostics": log,
                            "spec": scaffolded,
                        }),
                    )
                    .await;
                let repair_steps = repaired
                    .get("steps")
                    .and_then(|steps| steps.as_array())
                    .cloned()
                    .unwrap_or_default();
                eprintln!(
                    "\n══ THE REPAIR (pass {pass}) ══\n  {} step(s); {} refused; {} outside what a repair \
                     may touch",
                    repair_steps.len(),
                    repaired
                        .get("refused")
                        .and_then(|v| v.as_array())
                        .map(Vec::len)
                        .unwrap_or(0),
                    repaired
                        .get("unrepaired")
                        .and_then(|v| v.as_array())
                        .map(Vec::len)
                        .unwrap_or(0),
                );
                for entry in repaired
                    .get("unrepaired")
                    .and_then(|v| v.as_array())
                    .into_iter()
                    .flatten()
                {
                    eprintln!("  not ours to fix: {}", entry.as_str().unwrap_or_default());
                }
                assert!(
                    repaired.get("error").is_none(),
                    "the repair leg failed: {repaired}"
                );
                // Nothing to rewrite means nothing will change on a rebuild, and re-asking the same
                // question about the same log is a loop with no exit.
                if repair_steps.is_empty() {
                    break;
                }
                let applied = sys
                    .call(
                        "createProject/ExecutePlan",
                        serde_json::json!({
                            "rootDir": project_dir.to_string_lossy(),
                            "steps": repair_steps,
                        }),
                    )
                    .await;
                eprintln!(
                    "  applied: {}",
                    serde_json::to_string(&applied).unwrap_or_default()
                );
                log = build(&project_dir, &command);
                errors = compiler_errors(&log);
                eprintln!(
                    "\n══ THE BUILD AFTER REPAIR {pass} — {} ══",
                    if errors.is_empty() { "passed" } else { "failed" }
                );
                report_errors(&errors);
            }

            // The one thing asserted about the *scaffold*: the application's own component reached the
            // compiler, so cmake accepted the manifest the scaffold wrote (a leftover token, an absolute
            // library path, or no `REQUIRES` at all would stop it before the compiler ever ran).
            assert!(
                log.contains("esp-idf/main/CMakeFiles/__idf_main")
                    || log.contains("Project build complete"),
                "the application's own component never reached the compiler, so cmake did not accept \
                 what the scaffold wrote:\n{}",
                log.lines().rev().take(30).collect::<Vec<_>>().join("\n")
            );
            // And the one thing asserted about the **loop**: it ends with a build that passes — which,
            // for a recreated application, is the compiler's verdict on the design the model wrote.
            assert!(
                errors.is_empty(),
                "the recreated application did not build after repair. The compiler said:\n  {}\n\n{}",
                errors.join("\n  "),
                log.lines().rev().take(40).collect::<Vec<_>>().join("\n")
            );
        }
        Err(_) => eprintln!(
            "\nbuild: skipped — SPIRE_LIVE_BUILD_COMMAND was not set, so nothing built {}. It is the \
             command that builds in the application's directory (e.g. `. ~/esp/esp-idf/export.sh; \
             idf.py build`).",
            project_dir.display()
        ),
    }

    eprintln!(
        "\n✓ recreated `{}` in place from {} at {}",
        project_name,
        composition_path,
        project_dir.display()
    );
}

/// Run the build command in the application's directory, in the environment it inherits.
fn build(root: &std::path::Path, command: &str) -> String {
    let output = std::process::Command::new("bash")
        .arg("-c")
        .arg(command)
        .current_dir(root)
        .output()
        .expect("the build command runs");
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// The compiler's own error lines, which is what a repair turn is given.
fn compiler_errors(log: &str) -> Vec<String> {
    log.lines()
        .filter(|line| line.contains("error:"))
        .map(|line| line.trim().to_string())
        .collect()
}

fn report_errors(errors: &[String]) {
    if errors.is_empty() {
        eprintln!("  no compiler errors");
    }
    for error in errors {
        eprintln!("  {error}");
    }
}

/// Copy a directory tree — the library is copied rather than written to, so a live run is repeatable.
fn copy_tree(from: &std::path::Path, to: &std::path::Path) {
    std::fs::create_dir_all(to).expect("create the copy");
    for entry in std::fs::read_dir(from).expect("read the source") {
        let entry = entry.expect("an entry");
        let target = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).expect("copy a file");
        }
    }
}

/// `platforms/config` carries the **parts** a board declares, read from the graph through its
/// `Device` nodes and `devices`/`role` edges — the same facts `capabilities/profile` walks. The
/// configuration screen and the flow must not disagree about what a board carries, so both read the
/// one graph, and this pins the coordinator's half against the real actor.
#[tokio::test]
async fn platform_config_carries_the_declared_devices() {
    let sys = system("http://127.0.0.1:1/v1/chat/completions").await;

    // An in-memory store of this test's own: the harness spawns the graph but never initializes it,
    // and a write into an uninitialized store fails. The directory is unique per test so a snapshot
    // from a parallel run cannot be recovered.
    let tmp = tempfile::tempdir().expect("tempdir");
    let (t, r) = tokio::sync::oneshot::channel();
    sys.graph
        .send(MemoryGraphMessage::InitializeInMemory {
            data_dir: tmp.path().to_path_buf(),
            reply_to: t,
        })
        .await
        .expect("send init");
    r.await.expect("init reply").expect("init ok");

    // Seed through the real writer, with the flattened payload `seeder_input` produces.
    let board = serde_json::json!({
        "id": "board-with-rtc",
        "name": "Board With RTC",
        "properties": { "os": "esp-idf" },
        "capability_blocks": {
            "capabilities": ["timekeeping.rtc"],
            "realizes": [],
            "carries": [],
            "pins": [],
            "devices": [
                { "device": "rtc", "role": "timekeeping.rtc",
                  "properties": { "part": "BM8563", "address": "0x51" } }
            ]
        }
    });
    let (t, r) = tokio::sync::oneshot::channel();
    sys.graph
        .send(MemoryGraphMessage::BootstrapPlatforms {
            platforms: vec![board],
            reply_to: t,
        })
        .await
        .expect("send bootstrap");
    r.await.expect("bootstrap reply").expect("bootstrap ok");

    let config = sys.call("platforms/config", serde_json::json!({})).await;
    let platforms = config["platforms"].as_array().expect("platforms");
    let listed = platforms
        .iter()
        .find(|p| p["id"] == "board-with-rtc")
        .expect("the seeded board is listed");
    let devices = listed["capability_blocks"]["devices"]
        .as_array()
        .expect("devices");
    let rtc = devices
        .iter()
        .find(|d| d["name"] == "rtc")
        .expect("the board's part");
    assert_eq!(rtc["role"], "timekeeping.rtc");
    assert_eq!(rtc["properties"]["part"], "BM8563");
    assert_eq!(rtc["properties"]["address"], "0x51");

    // The catalogue, behind the same coordinator: every path a role may name, grouped by category,
    // and each one a path the validator would accept.
    let vocabulary = sys
        .call("capabilities/vocabulary", serde_json::json!({}))
        .await;
    let categories = vocabulary["categories"].as_array().expect("categories");
    assert!(
        categories.iter().any(|c| c["category"] == "media"
            && c["capabilities"]
                .as_array()
                .is_some_and(|paths| paths.iter().any(|p| p == "media.display"))),
        "the catalogue offers the paths the vocabulary knows: {vocabulary}"
    );
}

/// The agentic loop, on the real wiring: a tool round is *fed back* and followed by another
/// model call, and the turn ends on the model's text — not on the tool round.
///
/// This is the regression the single-round version could not survive. Its follow-up went out
/// with `tools` withheld, so a capture's second step came back as DSML text that nothing
/// executed. The request count is what fails if the loop collapses back to one call; the
/// reply is what fails if the tool round's own (empty) text is returned instead of the answer.
#[tokio::test]
async fn a_tool_round_is_followed_by_another_model_call_and_ends_on_its_text() {
    use std::sync::atomic::Ordering;

    let (url, requests, bodies) = fake_llm_scripted(vec![
        serde_json::json!({
            "role": "assistant",
            "content": null,
            "tool_calls": [{
                "id": "call_1",
                "type": "function",
                "function": {
                    "name": "platform/validate",
                    "arguments": "{\"yaml\":\"id: esp32-s3-devkitc-1\\nname: ESP32-S3\\nos: esp-idf\"}"
                }
            }]
        }),
        serde_json::json!({ "role": "assistant", "content": "Captured the board." }),
    ]);
    let sys = system(&url).await;

    let reply = sys
        .call(
            "llm/complete",
            serde_json::json!({ "prompt": "capture this board" }),
        )
        .await;

    let asked = requests.load(Ordering::SeqCst);
    assert_eq!(
        asked, 2,
        "the tool round must be answered by a second model call, not returned as the turn: {asked}"
    );
    assert_eq!(
        reply["content"].as_str(),
        Some("Captured the board."),
        "the turn ends on the model's text, not the tool round or its results: {reply}"
    );
    assert_eq!(
        reply["platforms_changed"].as_bool(),
        Some(false),
        "a validate-only turn wrote nothing, so the catalogue did not move — and the app must not \
         refresh a list that has not changed: {reply}"
    );
    assert_eq!(
        reply["composition_changed"].as_bool(),
        Some(false),
        "a validate-only turn wrote no composition, so no project's design moved: {reply}"
    );

    // The follow-up — the request the single-round version got wrong — must still offer the
    // tools, and must carry the result of the round before it. Withholding `tools` here is
    // what made a capture's second step come back as unexecutable DSML.
    let bodies = bodies.lock().unwrap();
    assert_eq!(bodies.len(), 2, "one body per model call: {bodies:?}");
    for (index, body) in bodies.iter().enumerate() {
        assert!(
            body.contains("\"tools\""),
            "round {} withheld the tools: {body}",
            index + 1
        );
    }
    assert!(
        bodies[1].contains("Tool execution results:"),
        "round 2 must carry the tool result back to the model: {}",
        bodies[1]
    );
}

/// A capture is handed the workflow's tools and nothing else.
///
/// The reported failure was not a parser or a loop problem: the model had the whole agent
/// toolbelt, spent its rounds in `workspace/getFolders` / `filesystem_list`, and never reached
/// `platform/validate`. The request body is where that is checkable — the workflow tools must be
/// advertised, and the repository browsers must not be.
#[tokio::test]
async fn a_capture_only_advertises_the_capture_workflow_tools() {
    let (url, _requests, bodies) = fake_llm_scripted(vec![
        serde_json::json!({ "role": "assistant", "content": "Which board do you want to capture?" }),
    ]);
    let sys = system_with_capture_intent(&url).await;

    let reply = sys
        .call(
            "llm/complete",
            serde_json::json!({ "prompt": "capture a board" }),
        )
        .await;
    assert_eq!(
        reply["content"].as_str(),
        Some("Which board do you want to capture?"),
        "an unnamed board is a question, not a turn of exploration: {reply}"
    );

    let bodies = bodies.lock().unwrap();
    let body = &bodies[0];
    // Tool names are sanitised for the API (`platform/validate` → `platform_validate`).
    for kept in [
        "platform_validate",
        "platform_write",
        "platforms_reload",
        "search_web",
    ] {
        assert!(
            body.contains(kept),
            "the workflow tool `{kept}` must be advertised: {body}"
        );
    }
    for withheld in [
        "filesystem_list",
        "workspace_getFolders",
        "rag_list-domains",
    ] {
        assert!(
            !body.contains(withheld),
            "`{withheld}` is the exploration that lost the capture: {body}"
        );
    }
}

/// The capture outlives the turn that started it.
///
/// "Add board…" sends "capture a board"; the model asks which board; the answer — a board name —
/// matches no intent pattern. Re-deriving the intent per turn would drop the guidance and the
/// narrowed tool surface at exactly that point, which is the wander the filter exists to stop.
#[tokio::test]
async fn a_capture_stays_open_when_the_board_name_arrives() {
    let (url, _requests, bodies) = fake_llm_scripted(vec![
        serde_json::json!({ "role": "assistant", "content": "Which board do you want to capture?" }),
        serde_json::json!({ "role": "assistant", "content": "Captured the M5Stack Core S3." }),
    ]);
    let sys = system_with_capture_intent(&url).await;

    let first = sys
        .call(
            "llm/complete",
            serde_json::json!({ "prompt": "capture a board" }),
        )
        .await;
    assert_eq!(
        first["content"].as_str(),
        Some("Which board do you want to capture?"),
        "{first}"
    );

    // The answer names no intent, so only the remembered capture mode keeps the discipline.
    let second = sys
        .call(
            "llm/complete",
            serde_json::json!({ "prompt": "M5Stack Core S3" }),
        )
        .await;
    assert_eq!(
        second["content"].as_str(),
        Some("Captured the M5Stack Core S3."),
        "{second}"
    );

    let bodies = bodies.lock().unwrap();
    assert_eq!(bodies.len(), 2, "one body per model call: {bodies:?}");
    for (index, body) in bodies.iter().enumerate() {
        assert!(
            body.contains("### Ask for the target first"),
            "round {} lost the capture guidance — the answer matches no intent: {body}",
            index + 1
        );
        assert!(
            !body.contains("filesystem_list"),
            "round {} fell back to the whole toolbelt: {body}",
            index + 1
        );
    }
}

/// A component create is a flow of its own: its own intent, its own guidance, its own tools.
///
/// The failure this guards against is the platform writer in front of a component turn (or the
/// component writer in front of a board turn). The two flows author different artifacts, so the
/// advertised request body is where the separation is checkable.
#[tokio::test]
async fn a_component_create_only_advertises_the_component_tools() {
    let (url, _requests, bodies) = fake_llm_scripted(vec![serde_json::json!({
        "role": "assistant",
        "content": "What should the component be — a driver or a library?"
    })]);
    let sys = system_with_capture_intent(&url).await;

    let reply = sys
        .call(
            "llm/complete",
            serde_json::json!({ "prompt": "create a component" }),
        )
        .await;
    assert_eq!(
        reply["content"].as_str(),
        Some("What should the component be — a driver or a library?"),
        "an unnamed component is a question, not a turn of exploration: {reply}"
    );

    let bodies = bodies.lock().unwrap();
    let body = &bodies[0];
    assert!(
        body.contains("## Component creation"),
        "the component guidance must reach the model: {body}"
    );
    // Tool names are sanitised for the API (`rag/search` → `rag_search`).
    for kept in [
        "idf_add_component",
        "idf_component_edit",
        "rag_search",
        "search_web",
    ] {
        assert!(
            body.contains(kept),
            "the component tool `{kept}` must be advertised: {body}"
        );
    }
    for withheld in [
        "platform_write",
        "platform_validate",
        "filesystem_list",
        "workspace_getFolders",
    ] {
        assert!(
            !body.contains(withheld),
            "`{withheld}` belongs to another flow: {body}"
        );
    }
}

/// The component flow outlives the turn that started it.
///
/// "Add component…" sends "create a component"; the model asks what it should be; the answer —
/// a name and a kind — matches no intent pattern. Only the remembered flow keeps the component
/// guidance and its narrowed surface in front of the model.
#[tokio::test]
async fn a_component_create_stays_open_when_the_kind_arrives() {
    let (url, _requests, bodies) = fake_llm_scripted(vec![
        serde_json::json!({
            "role": "assistant",
            "content": "What should the component be — a driver or a library?"
        }),
        serde_json::json!({
            "role": "assistant",
            "content": "Created rolling_average as a library component."
        }),
    ]);
    let sys = system_with_capture_intent(&url).await;

    let first = sys
        .call(
            "llm/complete",
            serde_json::json!({ "prompt": "create a component" }),
        )
        .await;
    assert_eq!(
        first["content"].as_str(),
        Some("What should the component be — a driver or a library?"),
        "{first}"
    );

    // The answer names no intent, so only the remembered component flow keeps the discipline.
    let second = sys
        .call(
            "llm/complete",
            serde_json::json!({ "prompt": "a library called rolling_average" }),
        )
        .await;
    assert_eq!(
        second["content"].as_str(),
        Some("Created rolling_average as a library component."),
        "{second}"
    );

    let bodies = bodies.lock().unwrap();
    assert_eq!(bodies.len(), 2, "one body per model call: {bodies:?}");
    for (index, body) in bodies.iter().enumerate() {
        assert!(
            body.contains("## Component creation"),
            "round {} lost the component guidance — the answer matches no intent: {body}",
            index + 1
        );
        assert!(
            body.contains("idf_add_component"),
            "round {} lost the component tools: {body}",
            index + 1
        );
        assert!(
            !body.contains("platform_write"),
            "round {} fell back to the platform writer: {body}",
            index + 1
        );
    }
}

/// A library the add accepts: the marker is its first check, and an empty `components/` is what a
/// live run writes into. The temp dir is the caller's, so the test owns when it goes away.
fn scratch_library() -> tempfile::TempDir {
    let library = tempfile::tempdir().expect("a temp dir");
    std::fs::write(
        library.path().join("CMakeLists.txt"),
        format!(
            "{}\nproject(sensors)\n",
            spire_esp32::build::idf_projects::LIBRARY_MARKER
        ),
    )
    .unwrap();
    library
}

/// A model's `idf_add_component` call, shaped as the wire sends it — the round that starts the fill.
fn add_component_call(root: &str, name: &str, kind: &str) -> serde_json::Value {
    serde_json::json!({
        "role": "assistant",
        "content": null,
        "tool_calls": [{
            "id": "call_add",
            "type": "function",
            "function": {
                "name": "idf_add_component",
                "arguments": serde_json::json!({
                    "root": root,
                    "name": name,
                    "kind": kind,
                })
                .to_string(),
            }
        }]
    })
}

/// The turn **after** the add is what phase 2 is about.
///
/// The create guidance ends by asking whether the code is wanted as well, and the answer ("yes
/// please, write the code") names no component, no kind and no intent pattern. The flow now survives
/// the add carrying the identity the add reported, so that turn still arrives as the component flow:
/// the fill section in front of the model, naming the component, with the component tools and not the
/// whole toolbelt. The add is a real one, into a scratch library, so the identity under test is the
/// one the tool actually returned rather than a fixture's idea of it.
#[tokio::test]
async fn a_component_create_that_landed_is_still_open_for_the_fill() {
    let library = scratch_library();
    let root = library.path().to_string_lossy().to_string();

    let add_call = add_component_call(&root, "rolling_average", "library");
    let (url, _requests, bodies) = fake_llm_scripted(vec![
        // Turn 1, round 1: the add. Round 2 answers it — and asks the question phase 2 exists for.
        add_call,
        serde_json::json!({
            "role": "assistant",
            "content": "Added rolling_average — want the code as well?"
        }),
        // Turn 2: the answer. It names no component, so only the remembered flow reaches the fill.
        serde_json::json!({ "role": "assistant", "content": "Filling rolling_average now." }),
    ]);
    let sys = system_with_capture_intent(&url).await;

    let first = sys
        .call(
            "llm/complete",
            serde_json::json!({ "prompt": "create a component" }),
        )
        .await;
    assert_eq!(
        first["components_changed"],
        serde_json::json!(true),
        "the add is the artifact that starts the fill: {first}"
    );
    assert!(
        library
            .path()
            .join("components/rolling_average/include/rolling_average.hpp")
            .is_file(),
        "the flow must be tested against a component that really exists: {first}"
    );

    let second = sys
        .call(
            "llm/complete",
            serde_json::json!({ "prompt": "yes please, write the code" }),
        )
        .await;
    assert_eq!(
        second["content"].as_str(),
        Some("Filling rolling_average now."),
        "{second}"
    );

    let bodies = bodies.lock().unwrap();
    // Turn 1's two rounds are the create; turn 2 is the fill.
    assert_eq!(bodies.len(), 3, "one body per model call: {bodies:?}");
    let create = &bodies[0];
    assert!(
        create.contains("## Component creation") && !create.contains("## Filling"),
        "before the add the door is still 'what should it be': {create}"
    );
    let fill = &bodies[2];
    assert!(
        fill.contains("## Filling `rolling_average`"),
        "the fill's guidance must name the component the add reported: {fill}"
    );
    assert!(
        fill.contains(&root),
        "and the library it reported, because the turn itself names neither: {fill}"
    );
    assert!(
        fill.contains("idf_component_edit"),
        "the fill is the edit tool: {fill}"
    );
    // The stage after a kept fill is the record's audit, so the tool has to be on the surface the
    // fill turn is offered — a flow whose next step is not callable cannot finish.
    assert!(
        fill.contains("idf_component_audit"),
        "the audit is the stage a kept fill hands over to, so it must be on the surface: {fill}"
    );
    assert!(
        !fill.contains("symbols_rename") && !fill.contains("platform_write"),
        "the fill keeps the component surface rather than falling back to the toolbelt: {fill}"
    );
}

/// The flow closes when the person moves on.
///
/// A remembered flow claims turns, so the way out has to be real: on the cancel words the flow is
/// dropped *before* this turn's guidance is chosen, and the next turn arrives as ordinary chat — the
/// whole toolbelt and neither discipline.
#[tokio::test]
async fn a_component_fill_closes_when_the_person_moves_on() {
    let library = scratch_library();
    let root = library.path().to_string_lossy().to_string();
    let (url, _requests, bodies) = fake_llm_scripted(vec![
        add_component_call(&root, "rolling_average", "library"),
        serde_json::json!({
            "role": "assistant",
            "content": "Added rolling_average — want the code as well?"
        }),
        // The person changes their mind, then asks for something else.
        serde_json::json!({ "role": "assistant", "content": "No problem." }),
        serde_json::json!({ "role": "assistant", "content": "Ready for whatever is next." }),
    ]);
    let sys = system_with_capture_intent(&url).await;

    for prompt in ["create a component", "never mind, forget it"] {
        sys.call("llm/complete", serde_json::json!({ "prompt": prompt }))
            .await;
    }
    let third = sys
        .call(
            "llm/complete",
            serde_json::json!({ "prompt": "what else can you do?" }),
        )
        .await;
    assert_eq!(
        third["content"].as_str(),
        Some("Ready for whatever is next."),
        "{third}"
    );

    let bodies = bodies.lock().unwrap();
    assert_eq!(bodies.len(), 4, "one body per model call: {bodies:?}");
    for (index, body) in bodies.iter().enumerate().skip(2) {
        assert!(
            !body.contains("## Filling") && !body.contains("## Component creation"),
            "turn {} still carries the component flow after a cancel: {body}",
            index
        );
        assert!(
            body.contains("symbols_rename"),
            "turn {} should be ordinary chat, with the whole toolbelt: {body}",
            index
        );
    }
}

/// A component the library already has is refused **through the tool**, not only in the writer.
///
/// The model's call is where the mistake is made — "add an sht20 driver" on a library that ships
/// one — so the refusal has to arrive in the shape every other tool error does, and the component
/// that is already there has to come out of it untouched.
#[tokio::test]
async fn adding_a_component_the_library_already_has_is_refused_through_the_tool() {
    let sys = system(&fake_llm(vec![])).await;
    let library = tempfile::tempdir().expect("a temp dir");
    std::fs::write(
        library.path().join("CMakeLists.txt"),
        "set(SPIRE_PROJECT_STRUCTURE idf_library)\nproject(sensors)\n",
    )
    .unwrap();

    let first = sys
        .tool(
            "idf_add_component",
            serde_json::json!({
                "root": library.path().to_string_lossy(),
                "name": "rolling_average",
                "kind": "library",
            }),
        )
        .await;
    assert!(
        first["files"]
            .as_array()
            .map(|files| !files.is_empty())
            .unwrap_or(false),
        "the first add is the artifact this test protects: {first}"
    );
    let header = library
        .path()
        .join("components/rolling_average/include/rolling_average.hpp");
    let written = std::fs::read_to_string(&header).expect("the stub's header");

    // The same name as a **driver**: a different skeleton, so a guard that refused only *after*
    // writing would leave the component half of each.
    let second = sys
        .tool(
            "idf_add_component",
            serde_json::json!({
                "root": library.path().to_string_lossy(),
                "name": "rolling_average",
                "kind": "driver",
                "bus": "i2c",
            }),
        )
        .await;
    let error = second["error"].as_str().unwrap_or_default();
    assert!(error.contains("already in this library"), "{second}");
    assert!(error.contains("idf_component_edit"), "{second}");
    assert_eq!(
        std::fs::read_to_string(&header).expect("untouched"),
        written,
        "a refused add leaves the component it found exactly as it was"
    );
}

// ─────────────────────────────────────────────────────────────────────────────────────
// The component flow with a **REAL model**: does the door it opens on, and the guidance behind it,
// actually put a component in the library — and then write its code?
//
// Everything else in this section holds the model's text constant, so the plumbing is on trial.
// This one inverts that: the router, the intent, the guidance, the narrowed surface and the add are
// the ones the app ships, and the model is the only variable. It is gated twice — `#[ignore]` so a
// plain `cargo test` never spends money, and a runtime check so even `--ignored` skips cleanly with
// no key configured. One more gate, because a create **writes** a component and the vendored
// library is not a test fixture:
//
//   SPIRE_LIBRARY_ROOT=<an empty scratch directory>   where the component is written
//   SPIRE_APP_NAME=spire-esp32                        so the loader finds the app's own config
//
//     SPIRE_APP_NAME=spire-esp32 SPIRE_LIBRARY_ROOT=/tmp/lib-live \
//       cargo test -p spire-esp32 --test system_flow_tests -- --ignored --nocapture
//
// The root is furnished here and must hold no components, for two reasons: a run against a real
// library would write a stub into it, and a second run against the same scratch root would be
// refused (`components/<name> is already in this library`) rather than prove anything. Leaving the
// root in place afterwards is the point of a person choosing it — the artifact is there to look at.
//
// Two turns, because the flow has two stages: the add, then the sentence that answers the model's
// own "want the code as well?" — a sentence with no noun in it, which only the remembered flow can
// route. The second turn runs the real host build, so it needs `cmake` and a C++ compiler.
// ─────────────────────────────────────────────────────────────────────────────────────
#[ignore = "live model: spends real API calls and writes a scratch library — run explicitly with `--ignored`"]
#[tokio::test]
async fn a_real_model_adds_a_component_to_the_scratch_library() {
    // ── The gates ──
    let configs = spire_core::config::resolve_llm_configs();
    if configs.base.api_key.is_empty() {
        eprintln!(
            "skipped: no deepseek.api_key in {}\n             A test binary is not named `spire-esp32`, so `SPIRE_APP_NAME=spire-esp32` is what\n             points this at the app's own config dir.",
            spire_core::config::llm_profiles_path().display()
        );
        return;
    }
    let Ok(root) = std::env::var(spire_esp32::library::LIBRARY_ROOT_ENV) else {
        eprintln!(
            "skipped: set {} to an empty scratch directory — the component is written there, never \
             into the vendored library",
            spire_esp32::library::LIBRARY_ROOT_ENV
        );
        return;
    };
    let root = std::path::PathBuf::from(root);
    if let Err(why) = furnish_scratch_library(&root) {
        eprintln!("skipped: {why}");
        return;
    }
    eprintln!(
        "live model: {} at {}; writing into {}",
        configs.coding.model,
        configs.coding.api_url,
        root.display()
    );

    let before = components_in(&root);
    let sys = system_with_llm(configs, true).await;

    // ── The turn ──
    // The sentence names a kind and a name, so the guidance has everything it needs to add without
    // asking. "Just add it" keeps this turn to the skeleton; the fill is the *next* turn, below.
    let first = "add a library called rolling_average that keeps the average of the last eight \
                 samples — just add it for now, don't write the code yet";
    // Said once, then repeated: a real model may still ask a question first ("a library, or a
    // driver?"), and the flow staying open through that answer is behaviour proven deterministically
    // next door. This turn supplies the answer rather than failing on a legitimate question.
    let follow_up = "rolling_average, a library: it keeps the average of the last eight float \
                     samples. Please add it now.";

    let mut turns: Vec<serde_json::Value> = Vec::new();
    let mut added: Option<String> = None;
    for turn in 0..3 {
        let prompt = if turn == 0 { first } else { follow_up };
        // A guard, not an expectation: a reasoning model that researches before writing is slow,
        // and a hung call should read as the network or the API, never as a defect in the flow.
        let reply = tokio::time::timeout(
            std::time::Duration::from_secs(300),
            sys.call("llm/complete", serde_json::json!({ "prompt": prompt })),
        )
        .await
        .expect("the live model call timed out — network/API, not the flow");
        assert!(
            reply.get("error").is_none(),
            "the component flow answered with an error: {reply}"
        );
        turns.push(serde_json::json!({ "prompt": prompt, "reply": reply }));

        let appeared = new_components(&root, &before);
        assert!(
            appeared.len() <= 1,
            "one turn added {} components: {appeared:?} — the flow adds the one it was asked for",
            appeared.len()
        );
        if let Some(name) = appeared.into_iter().next() {
            added = Some(name);
            break;
        }
    }

    let ident = added.unwrap_or_else(|| {
        panic!(
            "the live model did not add a component in three turns:\n{}",
            serde_json::to_string_pretty(&turns).unwrap_or_default()
        )
    });
    eprintln!("added components/{ident}");

    // ── The artifact, not the prose ──
    // A different part is a different component, so a name that has nothing to do with the sentence
    // is a failure; a suffix on the name asked for is not (a model may qualify it), so this is
    // `starts_with` rather than equality.
    assert!(
        ident.starts_with("rolling"),
        "the turn was about `rolling_average` and the model added `{ident}` — a component nothing \
         asked for"
    );
    let dir = root.join("components").join(&ident);
    let cmake = std::fs::read_to_string(dir.join("CMakeLists.txt"))
        .unwrap_or_else(|e| panic!("components/{ident}/CMakeLists.txt: {e}"));
    assert!(
        cmake.contains("set(SPIRE_COMPONENT_KIND library)"),
        "the model was asked for a library, so the skeleton has to state that kind: {cmake}"
    );
    for file in [
        format!("include/{ident}.hpp"),
        format!("src/{ident}.cpp"),
        format!("test/{ident}_test.cpp"),
        // The spec projection is written beside the skeleton from the same call, and it is what
        // every later edit starts from — a component without one is an add that half landed.
        "SPIRE.component.yaml".to_string(),
    ] {
        assert!(
            dir.join(&file).is_file(),
            "components/{ident} is missing {file} — the add returned before the artifact was whole"
        );
    }

    // ── The second turn: the fill ──
    // "yes please, write the code" names no component, no kind and no intent pattern. If the flow did
    // not survive the add, this turn arrives as ordinary chat — no fill guidance, the whole toolbelt —
    // and the model is not even told which component the conversation is about. What is asserted is
    // the artifact: the template is replaced only by a fill that passed the component's own host test.
    let source = dir.join(format!("src/{ident}.cpp"));
    let header = dir.join(format!("include/{ident}.hpp"));
    let stub_source = std::fs::read_to_string(&source).expect("the skeleton's source");
    let stub_header = std::fs::read_to_string(&header).expect("the skeleton's header");

    let reply = tokio::time::timeout(
        std::time::Duration::from_secs(900),
        sys.call(
            "llm/complete",
            serde_json::json!({ "prompt": "yes please, write the code" }),
        ),
    )
    .await
    .expect("the live fill timed out — network/API or a host build, not the flow");
    assert!(
        reply.get("error").is_none(),
        "the fill answered with an error: {reply}"
    );
    eprintln!(
        "fill (components_changed={}): {}",
        reply
            .get("components_changed")
            .map(|v| v.to_string())
            .unwrap_or_else(|| "absent".to_string()),
        reply.get("content").and_then(|v| v.as_str()).unwrap_or("")
    );

    // The flow's own completion fact, read from the tool result rather than the model's words: an
    // `idf_component_edit` that the host test kept.
    assert_eq!(
        reply["components_changed"],
        serde_json::json!(true),
        "the fill did not land — no `idf_component_edit` was kept:\n{reply}"
    );
    // And the tree agrees: a kept run rewrites at least one of the three files, and a refused one
    // leaves all three exactly as they were.
    let filled_header = std::fs::read_to_string(&header).expect("the filled header");
    let filled_source = std::fs::read_to_string(&source).expect("the filled source");
    assert!(
        filled_header != stub_header || filled_source != stub_source,
        "a fill was reported but neither file moved — a fill that changes nothing cannot have \
         passed a gate"
    );

    // The record is the other half of the same claim: a kept run is an `EditRecord` in the library's
    // own store, so a later `component_status` row can say *code filled* rather than *described*.
    let history = sys
        .tool(
            "idf_component_history",
            serde_json::json!({ "root": root.to_string_lossy(), "name": ident, "limit": 5 }),
        )
        .await;
    assert!(
        history["count"].as_u64().unwrap_or(0) > 0,
        "the fill left no edit history: {history}"
    );
}

/// The components under `root`, sorted — the before/after reading the live test diffs.
fn components_in(root: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(root.join("components"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .map(|entry| entry.file_name().to_string_lossy().to_string())
        .collect();
    names.sort();
    names
}

/// What appeared under `components/` since `before`.
fn new_components(root: &std::path::Path, before: &[String]) -> Vec<String> {
    components_in(root)
        .into_iter()
        .filter(|name| !before.contains(name))
        .collect()
}

/// Make `root` an empty library a live run may write one component into — or say why it will not.
///
/// The add refuses anything whose `CMakeLists.txt` does not carry `LIBRARY_MARKER`, so a scratch
/// root is furnished with one. Anything that already looks lived-in is refused instead of tidied:
/// this never deletes, and never writes into a directory that might be somebody's library.
fn furnish_scratch_library(root: &std::path::Path) -> Result<(), String> {
    std::fs::create_dir_all(root)
        .map_err(|e| format!("{} is not a directory this can create: {e}", root.display()))?;

    let existing = components_in(root);
    if !existing.is_empty() {
        return Err(format!(
            "{} already holds {} component(s): {}. A live run writes a stub into the library it is \
             pointed at, and a second run against the same root would be refused as `already in this \
             library`. Point {} at an empty directory, or empty that one, and run again.",
            root.display(),
            existing.len(),
            existing.join(", "),
            spire_esp32::library::LIBRARY_ROOT_ENV
        ));
    }

    let marker = root.join("CMakeLists.txt");
    match std::fs::read_to_string(&marker) {
        Ok(text) if text.contains(spire_esp32::build::idf_projects::LIBRARY_MARKER) => Ok(()),
        Ok(_) => Err(format!(
            "{} has a CMakeLists.txt without `{}` — a component belongs to a component library, and \
             this is refused rather than written into something else",
            root.display(),
            spire_esp32::build::idf_projects::LIBRARY_MARKER
        )),
        Err(_) => {
            // No marker, and nothing to protect: furnish the shelf the add expects.
            std::fs::write(
                &marker,
                format!(
                    "{}\nproject(live_scratch)\n",
                    spire_esp32::build::idf_projects::LIBRARY_MARKER
                ),
            )
            .map_err(|e| format!("{} could not be written: {e}", marker.display()))
        }
    }
}

/// The live test's gate, checked without a model.
///
/// A scratch root is furnished with the marker the add requires; a root that already holds
/// components is refused and left exactly as it was; a root whose `CMakeLists.txt` declares
/// something other than a library is refused too. The last two are the ones that matter — a live
/// run must never write a stub into a library somebody built.
#[test]
fn the_live_scratch_library_is_furnished_or_refused() {
    let tmp = tempfile::tempdir().expect("a temp dir");
    let root = tmp.path().join("lib-live");

    furnish_scratch_library(&root).expect("an absent root is furnished");
    let cmake = std::fs::read_to_string(root.join("CMakeLists.txt")).expect("the furnished marker");
    assert!(
        cmake.contains(spire_esp32::build::idf_projects::LIBRARY_MARKER),
        "the add's first check is the marker, so the scratch library has to carry it: {cmake}"
    );
    // Furnished and empty: a second call passes rather than treating its own work as lived-in.
    furnish_scratch_library(&root).expect("a furnished, empty library passes again");
    assert!(components_in(&root).is_empty());

    // A component in it is somebody's library, not a scratch root.
    std::fs::create_dir_all(root.join("components/sht20")).unwrap();
    let refusal = furnish_scratch_library(&root).expect_err("a lived-in library is refused");
    assert!(refusal.contains("sht20"), "{refusal}");
    assert!(
        root.join("components/sht20").is_dir(),
        "the refusal deletes nothing"
    );
    assert_eq!(
        new_components(&root, &[]),
        vec!["sht20".to_string()],
        "the diff the live test reads sees the component that appeared"
    );

    // And a project that is not a library is refused rather than written into: an application's
    // parts belong to the application, which is what the add itself says.
    let application = tmp.path().join("an-application");
    std::fs::create_dir_all(&application).unwrap();
    std::fs::write(
        application.join("CMakeLists.txt"),
        "set(SPIRE_PROJECT_STRUCTURE idf_application)\n",
    )
    .unwrap();
    let refusal = furnish_scratch_library(&application).expect_err("an application is refused");
    assert!(refusal.contains("without"), "{refusal}");
}

///
/// A model that tool-calls on every round never produces text; returning that empty round is
/// exactly what "Add board does nothing" saw. The turn must end with an answer that says what to
/// do next, and the loop must stay bounded — at the *capture* budget now, which is larger than a
/// chat turn's because a real capture needs the room.
#[tokio::test]
async fn hitting_the_tool_round_cap_still_answers_the_user() {
    use std::sync::atomic::Ordering;

    let tool_round = serde_json::json!({
        "role": "assistant",
        "content": null,
        "tool_calls": [{
            "id": "call_1",
            "type": "function",
            "function": {
                "name": "platform/validate",
                "arguments": "{\"yaml\":\"id: esp32-s3-devkitc-1\\nname: ESP32-S3\\nos: esp-idf\",\"kind\":\"board\"}"
            }
        }]
    });
    let (url, requests, _bodies) = fake_llm_scripted(vec![tool_round; CAPTURE_TOOL_ROUNDS]);
    let sys = system_with_capture_intent(&url).await;

    let reply = sys
        .call(
            "llm/complete",
            serde_json::json!({ "prompt": "capture a board" }),
        )
        .await;

    assert_eq!(
        requests.load(Ordering::SeqCst),
        CAPTURE_TOOL_ROUNDS,
        "the capture loop is bounded at its budget: {reply}"
    );
    let content = reply["content"].as_str().unwrap_or("");
    assert!(
        !content.trim().is_empty(),
        "a capped turn must not be silent: {reply}"
    );
    assert!(
        content.contains("which board"),
        "the capped capture asks for the target it never had: {content}"
    );
}

/// A capture legitimately needs more rounds than a chat turn — research, validate, write,
/// validate, write, reload, fix-and-repeat — so the old eight-round cap ended a *correct*
/// capture before the board was written. A capture turn now gets a larger budget and finishes
/// on the model's answer even when that answer comes after more than eight tool rounds.
#[tokio::test]
async fn a_capture_that_needs_more_than_eight_rounds_still_completes() {
    use std::sync::atomic::Ordering;

    let tool_round = serde_json::json!({
        "role": "assistant",
        "content": null,
        "tool_calls": [{
            "id": "call_1",
            "type": "function",
            "function": {
                "name": "platform/validate",
                "arguments": "{\"yaml\":\"id: esp32-s3-devkitc-1\\nname: ESP32-S3\\nos: esp-idf\",\"kind\":\"board\"}"
            }
        }]
    });
    // Ten tool rounds, then the answer: more than the eight-round chat cap, so an 8-round loop
    // would have stopped short and returned the "ran out of steps" message instead.
    let mut script = vec![tool_round; 10];
    script.push(serde_json::json!({ "role": "assistant", "content": "Captured the board." }));
    let (url, requests, _bodies) = fake_llm_scripted(script);
    let sys = system_with_capture_intent(&url).await;

    let reply = sys
        .call(
            "llm/complete",
            serde_json::json!({ "prompt": "capture a board" }),
        )
        .await;

    assert_eq!(
        requests.load(Ordering::SeqCst),
        11,
        "the capture turn must run past eight rounds: {reply}"
    );
    assert_eq!(
        reply["content"].as_str(),
        Some("Captured the board."),
        "the capture finishes on the model's answer instead of capping at eight: {reply}"
    );
}

/// `platforms/reload` returns `ok` even for a bare reload (no `board`, nothing resolved), so a
/// successful reload is not proof that a capture landed. A capture that reloads mid-flight must
/// stay open; otherwise the next turn drops the guidance and the narrowed tool surface, and a
/// capped turn answers with the generic "couldn't finish that in one turn" instead of continuing.
#[tokio::test]
async fn a_bare_platforms_reload_does_not_end_the_capture() {
    let (url, _requests, bodies) = fake_llm_scripted(vec![
        // Turn 1: ask for the target — a capture turn, no tool call.
        serde_json::json!({ "role": "assistant", "content": "Which board do you want to capture?" }),
        // Turn 2: a bare reload — `ok`, but no board written — then an answer.
        serde_json::json!({
            "role": "assistant",
            "content": null,
            "tool_calls": [{
                "id": "call_reload",
                "type": "function",
                "function": { "name": "platforms/reload", "arguments": "{}" }
            }]
        }),
        serde_json::json!({ "role": "assistant", "content": "Captured the M5Stack Core S3." }),
        // Turn 3: an unrelated prompt that matches no intent.
        serde_json::json!({ "role": "assistant", "content": "Ready for the next board." }),
    ]);
    let sys = system_with_capture_intent(&url).await;

    sys.call(
        "llm/complete",
        serde_json::json!({ "prompt": "capture a board" }),
    )
    .await;
    sys.call(
        "llm/complete",
        serde_json::json!({ "prompt": "M5Stack Core S3" }),
    )
    .await;
    let third = sys
        .call(
            "llm/complete",
            serde_json::json!({ "prompt": "what next?" }),
        )
        .await;
    assert_eq!(
        third["content"].as_str(),
        Some("Ready for the next board."),
        "{third}"
    );

    let bodies = bodies.lock().unwrap();
    let third_body = bodies.last().expect("the third turn's request");
    assert!(
        third_body.contains("### Ask for the target first"),
        "a bare platforms/reload dropped the capture; the next turn lost its guidance: {third_body}"
    );
    assert!(
        !third_body.contains("filesystem_list"),
        "the capture fell back to the whole toolbelt after a bare reload: {third_body}"
    );
}
