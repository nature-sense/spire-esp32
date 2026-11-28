// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! **Recreate an ESP-IDF application from its `composition.spire`** — the whole loop, headlessly,
//! through the app's own doors.
//!
//! `createProject/ParseComposition` reads and checks the design, `createProject/Scaffold` writes the
//! tree from it, `createProject/Fill` asks the model for the plan, and `createProject/ExecutePlan`
//! writes what it planned. Nothing here reimplements any of that: the coordinator, the creation
//! actor, the LLM actor and the build manager are the app's. Only the wiring is this file's, and it
//! is the wiring `tests/system_flow_tests.rs` establishes as the app's own.
//!
//! The **standalone binary cannot run this**: `createProject/*` is an FFI-inline method set that
//! answers "FFI dispatch deps not attached (standalone binary)" until the app (or a harness like
//! this one) sends `CoordinatorMessage::SetFfiDeps`. That is why the recreate lives here and not
//! behind a CLI flag.
//!
//! # Running it
//!
//! ```text
//! SPIRE_COMPOSITION=../sen66-ble/composition.spire \
//! SPIRE_TARGET=../sen66-ble-regen \
//!   cargo run -p spire-esp32 --example recreate_application
//! ```
//!
//! `SPIRE_COMPOSITION` defaults to `<repo>/sen66-ble/composition.spire`, `SPIRE_TARGET` to
//! `<repo>/sen66-ble-regen`, `SPIRE_LIBRARY` to the repository's `idf/` library, and `SPIRE_GOAL` to
//! the composition's own `description`. The target is **emptied first** — a recreate is not a merge,
//! and a stale file the fill no longer writes would be read as the answer.
//!
//! The build leg is deliberately **not** run here: `spire-esp32 --build-composition <dir>` is the
//! one-shot binary door for exactly that, and a cross-build in-process would hide which door failed.
//! The last line of this run prints the command.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use anyhow::{bail, Context, Result};
use spire_actor::registry::ServiceRegistry;
use spire_actor::{Actor, ActorSystem};
use spire_core::modules::{FilesystemMessage, FilesystemModule};
use spire_core::subsystems::graph::memory_graph::{MemoryGraphActor, MemoryGraphMessage};
use spire_esp32::actors::{
    build_default_registry, BuildManagerActor, BuildManagerMessage, ChatActor, CoordinatorActor,
    CoordinatorMessage, FfiSharedState, LlmActor, LlmRoleConfigs, McpClientActor,
    ProjectAnalyzerActor, ProjectAnalyzerMessage, ProjectQueryMessage, SystemActor,
    ToolRouterActor, ToolsActor,
};
use spire_esp32::build::{BuildModuleMessage, CmakeBuildModule, IdfBuildModule};
use spire_esp32::subsystems::project::project_creation::{
    ProjectCreationActor, ProjectCreationMessage,
};
use tokio::sync::{mpsc, oneshot};

/// A sender whose receiver is drained forever, for the channels this run never asks.
fn idle<T: Send + 'static>() -> mpsc::Sender<T> {
    let (tx, mut rx) = mpsc::channel(64);
    tokio::spawn(async move { while rx.recv().await.is_some() {} });
    tx
}

/// Spawn a build module and return its sender — `ffi.rs` keeps this private, so the harness keeps
/// its own copy (and fails loudly if the handshake ever changes).
fn spawn_module<A: Actor>(actor: A) -> mpsc::Sender<A::Message> {
    let (tx, rx) = mpsc::channel::<A::Message>(32);
    actor.spawn(rx);
    tx
}

/// Ask a module what it can do, then register it with the build manager.
///
/// The manager starts with an **empty router**, and a module registered only in the `ServiceRegistry`
/// is not a module it can route by: a scaffold is recognised by the config file a module *claims*, so
/// without this both ESP-IDF project types answer "no build module owns config file".
async fn register_build_module(
    cap_name: &str,
    module_tx: mpsc::Sender<BuildModuleMessage>,
    bm_tx: &mpsc::Sender<BuildManagerMessage>,
) {
    let (reply_tx, reply_rx) = oneshot::channel();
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

/// Send one request and wait for the coordinator's answer — the envelope the UI sends, so anything
/// reachable here is reachable from the app.
async fn call(
    coord_tx: &mpsc::Sender<CoordinatorMessage>,
    method: &str,
    params: serde_json::Value,
) -> Result<serde_json::Value> {
    let (tx, rx) = oneshot::channel();
    coord_tx
        .send(CoordinatorMessage::HandleRequest {
            method: method.to_string(),
            params,
            response_tx: tx,
        })
        .await
        .context("send HandleRequest")?;
    Ok(rx.await.context("the coordinator dropped the reply")?)
}

/// The app's actor graph, minus what a headless run cannot have (the IDE transport, live MCP
/// servers, the plan orchestrator) — the same graph `system_flow_tests.rs` builds.
struct Wired {
    coord: mpsc::Sender<CoordinatorMessage>,
}

async fn wire(configs: LlmRoleConfigs) -> Result<Wired> {
    let system = ActorSystem::new();

    // Real, because these two are what the Spine actually talks to: the graph the diagnostics are
    // read from, and the build manager that writes them.
    let (memory_graph_tx, _) = system.spawn(MemoryGraphActor::new());
    let (bm_tx, _) = system.spawn(BuildManagerActor::new(memory_graph_tx.clone()));

    let (chat_tx, _) = system.spawn(ChatActor::new());
    let (mcp_tx, _) = system.spawn(McpClientActor::new());
    // Read before the config moves into the LLM actor, and kept for the creation actor below.
    let has_llm_key = !configs.base.api_key.is_empty();
    let (llm_tx, _) = system.spawn(LlmActor::new(configs));
    let (system_tx, _) = system.spawn(SystemActor::new());
    let creation_mcp_tx = mcp_tx.clone();
    let creation_llm_tx = llm_tx.clone();

    // The REAL tool registry: this is what `tools/call` resolves against, so a tool that is not
    // reachable from here is a tool the fill's agent loop cannot call either.
    let project_query_tx = idle();
    let tool_registry = build_default_registry(
        idle(),
        project_query_tx.clone(),
        Some(idle()),
        Some(idle()),
        Some(idle()),
        Some(idle()),
        idle(),
        idle(),
        idle(),
        idle(),
        idle(),
        bm_tx.clone(),
        idle(),
    )
    .await
    .map_err(anyhow::Error::msg)?;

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
        idle(),
        tool_router_tx,
        idle(),
        idle(),
    ));

    // ── The FFI dispatch deps ──
    // Every `createProject/*` handler resolves its actors from a REGISTRY, not from constructor
    // arguments, and answers "FFI dispatch deps not attached" without it. The app attaches this at
    // init (ffi.rs); a headless run has to attach it the same way.
    let registry = Arc::new(ServiceRegistry::new());
    let (project_analyzer_tx, _) = system.spawn(ProjectAnalyzerActor::new());
    let _ = registry.register::<ProjectAnalyzerMessage>("project.analyzer", project_analyzer_tx);
    let _ = registry.register::<BuildManagerMessage>("build.manager", bm_tx.clone());
    let _ = registry.register::<MemoryGraphMessage>("memory_graph", memory_graph_tx.clone());
    let _ = registry.register::<MemoryGraphMessage>("knowledge_graph", memory_graph_tx.clone());
    let _ = registry.register::<ProjectQueryMessage>("project.query", project_query_tx);

    // The **creation actor** and the filesystem it writes through. Without these, every
    // `createProject/*` request answers "lost: channel closed".
    let fs_tx = spawn_module(FilesystemModule::new());
    let _ = registry.register::<FilesystemMessage>("filesystem", fs_tx.clone());
    let mut project_creation = ProjectCreationActor::new(fs_tx, bm_tx.clone(), creation_mcp_tx);
    if has_llm_key {
        project_creation.set_llm(creation_llm_tx);
    }
    project_creation.set_memory_graph(memory_graph_tx.clone());
    let (project_creation_tx, _) = system.spawn(project_creation);
    let _ = registry.register::<ProjectCreationMessage>("project_creation", project_creation_tx);

    // The language modules. CMake is the host build system; ESP-IDF is the one an `idf_application`
    // scaffold is routed by, and both go to the manager so it can route by config file.
    let cmake_tx = spawn_module(CmakeBuildModule::new());
    let _ = registry.register::<BuildModuleMessage>("build_module_cmake", cmake_tx.clone());
    register_build_module("cmake", cmake_tx, &bm_tx).await;
    let idf_tx = spawn_module(IdfBuildModule::new());
    let _ = registry.register::<BuildModuleMessage>("build_module_idf", idf_tx.clone());
    register_build_module("esp-idf", idf_tx, &bm_tx).await;

    let (watcher_tx, _watcher_rx) = mpsc::channel::<spire_esp32::actors::FileChangeNotification>(8);
    coord_tx
        .send(CoordinatorMessage::SetFfiDeps {
            registry,
            state: Box::new(FfiSharedState {
                project_root: Mutex::new(None),
                analysis: Mutex::new(None),
                watcher_out_tx: watcher_tx,
            }),
        })
        .await
        .context("send SetFfiDeps")?;

    Ok(Wired { coord: coord_tx })
}

/// `SPIRE_COMPOSITION`, else the repository's `sen66-ble/composition.spire`.
fn composition_path() -> Result<PathBuf> {
    match std::env::var("SPIRE_COMPOSITION") {
        Ok(path) if !path.trim().is_empty() => Ok(PathBuf::from(path)),
        _ => Ok(repo_root()?.join("sen66-ble").join("composition.spire")),
    }
}

/// `SPIRE_TARGET`, else `<repo>/sen66-ble-regen` — a sibling of the reference, never on top of it.
fn target_path() -> Result<PathBuf> {
    match std::env::var("SPIRE_TARGET") {
        Ok(path) if !path.trim().is_empty() => Ok(PathBuf::from(path)),
        _ => Ok(repo_root()?.join("sen66-ble-regen")),
    }
}

fn repo_root() -> Result<PathBuf> {
    let start = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    // The workspace that holds the library and its applications — found, not counted, so a move
    // of either one fails here rather than creating a product in the wrong place.
    for candidate in start.ancestors() {
        if candidate.join("spire-esp32").is_dir() && candidate.join("sen66-ble").is_dir() {
            return Ok(candidate.to_path_buf());
        }
    }
    bail!("cannot locate the workspace root from {}", start.display())
}

/// The library the application is built against: `SPIRE_LIBRARY`, else the repository's `idf/`.
fn library_path() -> PathBuf {
    match std::env::var("SPIRE_LIBRARY") {
        Ok(path) if !path.trim().is_empty() => PathBuf::from(path),
        _ => spire_esp32::library::library_root(),
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    // The app names its own scope; a test binary does not, and this example is not named
    // `spire-esp32` either. `SPIRE_APP_NAME` still wins when it is set.
    spire_core::config::set_app_name("spire-esp32");

    let composition_path = composition_path()?;
    let target = target_path()?;
    let library = library_path();
    if !composition_path.is_file() {
        bail!(
            "{} is not a file — set SPIRE_COMPOSITION to the composition to recreate",
            composition_path.display()
        );
    }
    if !library.is_dir() {
        bail!(
            "{} is not a directory — set SPIRE_LIBRARY to the component library",
            library.display()
        );
    }
    let text = std::fs::read_to_string(&composition_path)
        .with_context(|| format!("read {}", composition_path.display()))?;

    // The concrete entry each role uses: planning derives the plan, base runs the agent loop.
    let configs = spire_core::config::resolve_llm_configs();
    if configs.base.api_key.is_empty() {
        bail!(
            "no LLM key in {} (or the scope SPIRE_APP_NAME names) — the fill is the point of this \
             run, so there is nothing to do without one",
            spire_core::config::llm_profiles_path().display()
        );
    }

    let project_name = target
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| "recreated".to_string());

    println!("composition {}", composition_path.display());
    println!("target      {}", target.display());
    println!("library     {}", library.display());
    println!(
        "model       {}  ({})",
        configs.planning.model, configs.planning.api_url
    );

    // A recreate is not a merge: a file the fill no longer writes would be read as part of the
    // answer, and every check afterwards would be checking the reference instead of the run.
    if target.exists() {
        std::fs::remove_dir_all(&target).with_context(|| format!("empty {}", target.display()))?;
    }
    std::fs::create_dir_all(&target).with_context(|| format!("create {}", target.display()))?;
    println!();

    let wired = wire(configs).await?;
    let coord = &wired.coord;

    // ── 1. The design ──
    let started = std::time::Instant::now();
    let designed = call(
        coord,
        "createProject/ParseComposition",
        serde_json::json!({ "text": text, "name": "composition.spire" }),
    )
    .await?;
    if designed.get("error").is_some() {
        bail!("the composition did not parse: {designed}");
    }
    let spec = designed
        .get("spec")
        .cloned()
        .context("ParseComposition answered without a spec")?;
    let units = spec
        .get("units")
        .and_then(|units| units.as_array())
        .cloned()
        .unwrap_or_default();
    println!(
        "parse       ok in {:.1}s — {} units: {}",
        started.elapsed().as_secs_f32(),
        units.len(),
        units
            .iter()
            .filter_map(|unit| unit.get("id").and_then(|id| id.as_str()))
            .collect::<Vec<_>>()
            .join(", ")
    );

    // The goal the units are written from: the words the composition's author wrote, unless the
    // caller has words of their own.
    let goal = std::env::var("SPIRE_GOAL")
        .ok()
        .map(|goal| goal.trim().to_string())
        .filter(|goal| !goal.is_empty())
        .or_else(|| {
            spec.get("description")
                .and_then(|description| description.as_str())
                .map(str::to_string)
        })
        .unwrap_or_default();
    if goal.is_empty() {
        bail!("the composition carries no `description` and SPIRE_GOAL was not set");
    }

    // ── 2. The tree ──
    let started = std::time::Instant::now();
    let scaffolded = call(
        coord,
        "createProject/Scaffold",
        serde_json::json!({
            "projectName": project_name,
            "rootDir": target.to_string_lossy(),
            "language": "C++",
            "structure": "idf_application",
            "embedded": true,
            "embeddedRoot": library.to_string_lossy(),
            "application": spec,
            // The loop, not the toolchain: a board build belongs to `--build-composition`.
            "verifyBackends": false,
        }),
    )
    .await?;
    if scaffolded.get("error").is_some() {
        bail!("the application did not scaffold: {scaffolded}");
    }
    let files = scaffolded
        .get("files")
        .and_then(|files| files.as_array())
        .map(|files| files.len())
        .unwrap_or(0);
    println!(
        "scaffold    ok in {:.1}s — {files} files",
        started.elapsed().as_secs_f32()
    );

    // ── 3. The plan ──
    let started = std::time::Instant::now();
    let filled = call(
        coord,
        "createProject/Fill",
        serde_json::json!({
            "goal": goal,
            "rootDir": target.to_string_lossy(),
            "spec": scaffolded,
            "embeddedRoot": library.to_string_lossy(),
        }),
    )
    .await?;
    if filled.get("error").is_some() {
        bail!("the fill leg failed: {filled}");
    }
    let steps = filled
        .get("plan")
        .and_then(|plan| plan.get("steps"))
        .or_else(|| filled.get("steps"))
        .and_then(|steps| steps.as_array())
        .cloned()
        .unwrap_or_default();
    if steps.is_empty() {
        bail!("the fill returned no plan: {filled}");
    }
    let writes = steps
        .iter()
        .filter(|step| {
            // The plan is serialized for the wire, so the step's type arrives as `stepType`.
            step.get("stepType")
                .or_else(|| step.get("step_type"))
                .and_then(|kind| kind.as_str())
                == Some("write_source_file")
        })
        .count();
    println!(
        "fill        ok in {:.1}s — {} steps ({writes} writes)",
        started.elapsed().as_secs_f32(),
        steps.len()
    );

    // ── 4. The write ──
    let started = std::time::Instant::now();
    let executed = call(
        coord,
        "createProject/ExecutePlan",
        serde_json::json!({
            "rootDir": target.to_string_lossy(),
            "steps": steps,
        }),
    )
    .await?;
    if executed.get("error").is_some() {
        bail!("the plan was not executed: {executed}");
    }
    let results = executed.as_array().cloned().unwrap_or_default();
    // A `build` step in the plan is the creation actor's own gate, and it asks the build manager for
    // a tree that is already configured (`<root>/build`). The one-shot `--build-composition` door is
    // the one that configures and builds a fresh tree, so a failed build step is reported and left to
    // that door: what this run has to get right is the write. Any *other* failed step fails the run.
    let build_steps: Vec<String> = steps
        .iter()
        .filter(|step| {
            step.get("stepType")
                .or_else(|| step.get("step_type"))
                .and_then(|kind| kind.as_str())
                == Some("build")
        })
        .filter_map(|step| {
            step.get("id")
                .and_then(|id| id.as_str())
                .map(str::to_string)
        })
        .collect();
    let step_id = |result: &serde_json::Value| {
        result
            .get("step_id")
            .or_else(|| result.get("stepId"))
            .and_then(|id| id.as_str())
            .unwrap_or_default()
            .to_string()
    };
    let (deferred, failed): (Vec<serde_json::Value>, Vec<serde_json::Value>) = results
        .iter()
        .filter(|result| result.get("success").and_then(|ok| ok.as_bool()) != Some(true))
        .cloned()
        .partition(|result| build_steps.contains(&step_id(result)));
    println!(
        "execute     {}/{} steps in {:.1}s",
        results.len() - deferred.len() - failed.len(),
        results.len(),
        started.elapsed().as_secs_f32()
    );
    for failure in &failed {
        let id = step_id(failure);
        let message = failure
            .get("message")
            .and_then(|message| message.as_str())
            .unwrap_or("no message");
        println!("  x {id} — {message}");
    }
    for deferred in &deferred {
        let id = step_id(deferred);
        let message = deferred
            .get("message")
            .and_then(|message| message.as_str())
            .unwrap_or("no message")
            .lines()
            .next()
            .unwrap_or("no message");
        println!("  - {id} deferred to --build-composition — {message}");
    }

    // ── What it wrote ──
    let mut written = Vec::new();
    for entry in std::fs::read_dir(target.join("main"))
        .with_context(|| format!("list {}/main", target.display()))?
    {
        let path = entry.context("read an entry")?.path();
        if path.is_file() {
            let bytes = std::fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
            written.push((path, bytes));
        }
    }
    written.sort();
    println!("\nwritten into main/:");
    for (path, bytes) in &written {
        println!(
            "  {bytes:>7}  {}",
            path.file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_default()
        );
    }

    let report = serde_json::json!({
        "composition": composition_path.to_string_lossy(),
        "target": target.to_string_lossy(),
        "library": library.to_string_lossy(),
        "design": spec,
        "scaffold": scaffolded,
        "fill": filled,
        "executed": executed,
    });
    let report_path = std::env::var("SPIRE_REPORT").unwrap_or_else(|_| {
        std::env::temp_dir()
            .join("recreate_application.json")
            .to_string_lossy()
            .to_string()
    });
    std::fs::write(&report_path, serde_json::to_vec_pretty(&report)?)
        .with_context(|| format!("write {report_path}"))?;
    println!("\nreport      {report_path}");

    if !failed.is_empty() {
        bail!("{} plan steps failed — see the report", failed.len());
    }
    println!(
        "\nnext: spire-esp32 --build-composition {} --no-repair",
        target.display()
    );
    Ok(())
}
