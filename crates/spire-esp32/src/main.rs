// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! Spire Core — standalone binary entry point.
//!
//! This binary runs as a subprocess of the VS Code extension, communicating
//! via JSON-RPC 2.0 over a TCP loopback socket.
//!
//! Architecture:
//!   VS Code Extension (BidirectionalClient) ←→ spire-esp32 (this binary)
//!     - Core binds to 127.0.0.1:0 and prints "SPIRE_PORT=<port>" to stdout
//!     - Extension reads the port from stdout and connects via TCP
//!     - All JSON-RPC messages flow over the TCP connection
//!
//! Usage:
//!   cargo run --bin spire-esp32           # standalone (testing)
//!   cargo run --bin spire-esp32 -- --mcp  # with MCP client connections
//!
//! # One-shot: a composition in, a compiled application out
//!
//! `spire-esp32 --build-composition <dir>` answers **one** request —
//! `createProject/BuildComposition`, the door that verifies a tree against its `composition.spire`,
//! settles the manifest from what the composition reaches for, and builds with the repair loop — then
//! prints the answer as JSON and exits with `0`/`1`. It needs no extension and no client — the answer
//! goes to the shell — so it is the same pipeline the UI runs, reachable from a terminal.
//!
//! ```text
//! cargo run -p spire-esp32 -- --build-composition ../sen66-ble --force --no-repair
//! cargo run -p spire-esp32 -- --build-composition ../sen66-ble --rounds 3
//! ```
//!
//! `--force` builds a tree that does not match its design (the default refuses, and answers with the
//! gaps), `--no-repair` asks for a plain build instead of the compile-and-fix loop, `--no-settle`
//! leaves `main/idf_component.yml` alone, `--rounds N` caps both loops that have one (the gap refill's
//! and the compile-and-fix loop's), and `--no-refill` asks for a composition gap to be answered with the
//! refusal as it stands rather than with a model's rewrite of the file it names.

use chrono::Local;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tracing::{error, info, warn};

use spire_core::actors::tool_providers::ToolRouterActor;
use spire_core::actors::{
    ActorSystem, ChatActor, LlmActor, LlmRoleConfigs, McpClientActor, MemoryGraphActor,
    ProgressActor, SystemPromptActor, ToolOrchestrator, ToolsActor,
};
use spire_core::embedder::candle_embedder::CandleEmbedder;
use spire_core::models::embedding::Embedder;
use spire_core::modules::{
    FilesystemMessage, GitMessage, ProcessMessage, SearchMessage, TerminalMessage,
};
use spire_core::transport::socket::{
    IncomingNotification, IncomingRequestMessage, TransportActor, TransportMessage,
};
use spire_esp32::actors::tool_providers::build_default_registry;
use spire_esp32::actors::{
    CoordinatorActor, CoordinatorMessage, IntentRouterActor, PlanOrchestrator,
    ProjectAnalyzerActor, ProjectBuildActor, ProjectInstallActor, ProjectLintActor,
    ProjectQueryActor, ProjectSyncActor, ProjectTestActor, SystemActor, SystemMessage,
};
use spire_esp32::subsystems::build::build_manager::{BuildManagerActor, BuildManagerMessage};

/// Determine the log directory.
/// Priority: SPIRE_LOG_DIR env var, then {project_root}/.spire/logs,
/// then a temp dir. The directory is created in every branch so the caller
/// can `File::create` a log file without an extra mkdir.
fn log_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("SPIRE_LOG_DIR") {
        let dir = PathBuf::from(dir);
        let _ = std::fs::create_dir_all(&dir);
        return dir;
    }
    // Prefer project-local .spire/logs directory
    if let Ok(project_root) = std::env::var("SPIRE_PROJECT_ROOT") {
        let dir = PathBuf::from(project_root).join(".spire").join("logs");
        let _ = std::fs::create_dir_all(&dir);
        return dir;
    }
    // Fallback: use a temp directory
    let dir = std::env::temp_dir().join("spire-esp32-logs");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// Resolve a log file path that restarts on every extension start.
///
/// Naming scheme:
///   - 1st start on a given day: `spire-esp32.log.YYYY-MM-DD`
///   - 2nd start on the same day: `spire-esp32.log.YYYY-MM-DD.1`
///   - 3rd start: `spire-esp32.log.YYYY-MM-DD.2`
///   - etc.
///
/// The index resets on a new calendar day.
fn resolve_log_path(log_dir: &Path) -> PathBuf {
    let date = Local::now().format("%Y-%m-%d").to_string();
    let base = log_dir.join(format!("spire-esp32.log.{}", date));

    if !base.exists() {
        return base;
    }

    // Scan for the next available index
    for i in 1.. {
        let candidate = log_dir.join(format!("spire-esp32.log.{}.{}", date, i));
        if !candidate.exists() {
            return candidate;
        }
    }

    // Safety valve: should never reach here in practice
    base
}

/// Clean up old log files from previous days.
///
/// Log files are named `spire-esp32.log.YYYY-MM-DD` or `spire-esp32.log.YYYY-MM-DD.N`.
/// This function deletes any log files whose date does not match today's date,
/// keeping only the current day's logs.
fn cleanup_logs(log_dir: &PathBuf) {
    let today = Local::now().format("%Y-%m-%d").to_string();
    let today_prefix = format!("spire-esp32.log.{}", today);

    let dir = match std::fs::read_dir(log_dir) {
        Ok(d) => d,
        Err(e) => {
            warn!("Failed to list log directory for cleanup: {}", e);
            return;
        }
    };

    for entry in dir.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let filename = match path.file_name().and_then(|n| n.to_str()) {
            Some(f) => f.to_string(),
            None => continue,
        };

        // Only consider files matching the log pattern
        if !filename.starts_with("spire-esp32.log.") {
            continue;
        }

        // Skip today's logs
        if filename == today_prefix || filename.starts_with(&format!("{}.", today_prefix)) {
            continue;
        }

        // Delete old log files
        if let Err(e) = std::fs::remove_file(&path) {
            warn!("Failed to remove old log file {}: {}", filename, e);
        } else {
            info!("Removed old log file: {}", filename);
        }
    }
}

/// **One request, then exit** — what `--build-composition` asks for.
///
/// The binary's ordinary life is a subprocess of the extension: bind, print the port, wait for a
/// client, serve until Ctrl-C. This is the other life, and it exists because a `composition.spire` is
/// a file a person can have without an editor at all — so the pipeline that turns one into a built
/// application has to be reachable as a command, not only as a JSON-RPC method.
#[derive(Debug, Clone, PartialEq)]
struct OneShot {
    method: String,
    params: serde_json::Value,
}

/// Read the one-shot request out of the command line, if there is one.
///
/// Pure, so the flags are testable without starting the actor system: `Ok(None)` is the ordinary
/// "be a server" path, and `Err` is a usage mistake worth a message rather than a silent server.
fn one_shot_from_args<I: IntoIterator<Item = String>>(args: I) -> Result<Option<OneShot>, String> {
    let mut args = args.into_iter();
    let mut root: Option<String> = None;
    let mut force = false;
    let mut settle = true;
    let mut repair = true;
    let mut refill = true;
    let mut rounds: Option<u64> = None;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--build-composition" => {
                let Some(value) = args.next() else {
                    return Err(
                        "--build-composition needs a directory: the tree holding the composition.spire"
                            .to_string(),
                    );
                };
                root = Some(value);
            }
            "--force" => force = true,
            "--no-settle" => settle = false,
            "--no-repair" => repair = false,
            "--no-refill" => refill = false,
            "--rounds" => {
                let Some(value) = args.next() else {
                    return Err(
                        "--rounds needs a number: how many repair rounds at most".to_string()
                    );
                };
                match value.trim().parse::<u64>() {
                    Ok(n) => rounds = Some(n),
                    Err(_) => return Err(format!("--rounds '{value}' is not a number")),
                }
            }
            // Every other argument belongs to the server's own flags (`--mcp`, …): this parser reads
            // only what it is here for and leaves the rest alone.
            _ => {}
        }
    }

    let Some(root) = root else {
        return Ok(None);
    };
    // Absolute, because the build leg resolves the tree from the process's working directory and this
    // command may be run from anywhere.
    let root = std::fs::canonicalize(&root)
        .map_err(|e| format!("--build-composition '{root}' is not a directory ({e})"))?
        .to_string_lossy()
        .to_string();
    let mut params = serde_json::json!({ "rootDir": root });
    if force {
        params["force"] = serde_json::json!(true);
    }
    if !settle {
        params["settle"] = serde_json::json!(false);
    }
    if !repair {
        params["repair"] = serde_json::json!(false);
    }
    if !refill {
        params["refill"] = serde_json::json!(false);
    }
    if let Some(rounds) = rounds {
        params["maxRounds"] = serde_json::json!(rounds);
    }
    Ok(Some(OneShot {
        method: "createProject/BuildComposition".to_string(),
        params,
    }))
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // **Name the application, before anything reads a `~/.spire/<app>/…` path.** The host names
    // itself exactly this way when it starts the library (`ffi.rs`:
    // `set_app_name(env!("CARGO_PKG_NAME"))`), and every per-application convention — the platform
    // catalogue a build resolves a chip against, the LLM config, knowledge — is scoped by that name.
    // A standalone run that left it at the neutral default read `~/.spire/spire`, where this
    // application's catalogue and knowledge are not: `Platform::from_registry` resolved nothing,
    // so `opts_with_declared_platform` had nothing to route on and an ESP-IDF tree was built with
    // the cmake module — `cmake --build build` on a tree that has never been configured, which
    // fails in forty milliseconds and names no file. `idf.py build` is the invocation that both
    // configures and compiles, and it is reachable only through the `esp-idf` platform module.
    spire_core::config::set_app_name(env!("CARGO_PKG_NAME"));

    // ── A one-shot request, if the command line asks for one ──
    // Parsed before anything is spawned: a usage mistake should be one line on stderr, not a server
    // that starts and then exits.
    let one_shot = match one_shot_from_args(std::env::args().skip(1)) {
        Ok(one_shot) => one_shot,
        Err(usage) => {
            eprintln!("{usage}");
            std::process::exit(2);
        }
    };

    // ── Initialise tracing — log to a file (never stdout, which is JSON-RPC) ──
    let log_dir = log_dir();

    // Export SPIRE_LOG_DIR so that spawned MCP server subprocesses inherit it
    // and can write their own log files to the same directory.
    std::env::set_var("SPIRE_LOG_DIR", &log_dir);

    // Clean up old log files from previous days before creating today's log
    cleanup_logs(&log_dir);

    let log_path = resolve_log_path(&log_dir);

    // Open the log file directly (no daily rolling — we handle rotation ourselves)
    let log_file = std::fs::File::create(&log_path).expect("Failed to create log file");
    let (non_blocking, _guard) = tracing_appender::non_blocking::NonBlockingBuilder::default()
        .buffered_lines_limit(128) // flush more frequently (default is 32_768)
        .finish(log_file);

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| {
                tracing_subscriber::EnvFilter::new("info").add_directive(
                    "rust_mcp_sdk::mcp_runtimes::client_runtime=error"
                        .parse()
                        .expect("valid filter directive"),
                )
            }),
        )
        .with_writer(non_blocking)
        .with_ansi(false) // No ANSI escape codes in log files
        .init();

    info!("Spire Core starting...");
    info!("Logging to: {}", log_path.display());
    info!("SPIRE_LOG_DIR set to: {}", log_dir.display());

    // ── Initialise SeleneDB graph database with WAL persistence ──
    // The data directory is project-root/.spire/data so that
    // SeleneDB's snapshot and WAL files live in a dedicated subdirectory,
    // separate from logs and MCP config.
    let data_dir = if let Ok(dir) = std::env::var("SPIRE_DATA_DIR") {
        PathBuf::from(dir)
    } else if let Ok(project_root) = std::env::var("SPIRE_PROJECT_ROOT") {
        PathBuf::from(project_root).join(".spire").join("data")
    } else {
        std::env::temp_dir().join("spire-esp32-data")
    };

    std::fs::create_dir_all(&data_dir).expect("Failed to create data directory");

    info!("Data directory: {}", data_dir.display());

    // ── Resolve the project root early ──
    // Used by ProjectBuildActor (and others) to resolve relative build paths
    // to absolute paths before dispatching to MCP build tools.
    let project_root = std::env::var("SPIRE_PROJECT_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
            // Safety guard: never scan the root filesystem
            if cwd == *"/" {
                let fallback = PathBuf::from(".");
                warn!("SPIRE_PROJECT_ROOT not set and current_dir is '/', falling back to '.' — project sync will be skipped");
                fallback
            } else {
                cwd
            }
        });

    // ── Create the actor system ──
    let system = std::sync::Arc::new(ActorSystem::new());

    // Spawn the chat actor
    let (chat_tx, _chat_handle) = system.spawn(ChatActor::new());

    // Spawn the progress actor (must be before McpClientActor which needs progress_tx)
    let (progress_tx, _progress_handle) = system.spawn(ProgressActor::new());

    // Spawn the MCP client actor with progress notifications
    let (mcp_client_tx, _mcp_client_handle) =
        system.spawn(McpClientActor::with_progress(progress_tx.clone()));

    // Spawn the LLM actor. It starts on the compiled-in defaults and is given the
    // persisted profiles by the startup LLM-config phase; each role gets its own
    // entry (base, planning, coding), so they are pushed together.
    let (llm_tx, _llm_handle) = system.spawn(LlmActor::new(LlmRoleConfigs::default()));

    // Spawn the system actor
    let (system_tx, _system_handle) = system.spawn(SystemActor::new());

    // Spawn the memory graph actor (knowledge graph + config storage)
    let (memory_graph_tx, _memory_graph_handle) = system.spawn(MemoryGraphActor::new());

    // Spawn the project sync actor (three-phase project structure sync)
    let (project_sync_tx, _project_sync_handle) = system.spawn(ProjectSyncActor::new());

    // Spawn the project analyzer actor (semantic project analysis for LLM)
    let (project_analyzer_tx, _project_analyzer_handle) = system.spawn(ProjectAnalyzerActor::new());

    // Spawn the project query actor (semantic project queries for LLM)
    let (project_query_tx, _project_query_handle) = system.spawn(ProjectQueryActor::new());

    // Spawn the system prompt actor (caches prefix for DeepSeek prompt caching)
    let (system_prompt_tx, _system_prompt_handle) = system.spawn(SystemPromptActor::new());

    // Initialize the system prompt actor with the project query channel
    {
        let (tx, rx) = tokio::sync::oneshot::channel::<Result<(), String>>();
        let pq_tx = project_query_tx.clone();
        let project_tool_caller: spire_core::actors::system_prompt::ProjectToolCaller =
            std::sync::Arc::new(move |tool: String, args: serde_json::Value| {
                let tx = pq_tx.clone();
                Box::pin(async move {
                    let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
                    if tx
                        .send(spire_esp32::subsystems::project::project_query::ProjectQueryMessage::CallTool {
                            tool,
                            args,
                            reply_to: reply_tx,
                        })
                        .await
                        .is_err()
                    {
                        return serde_json::json!({"error": "ProjectQuery channel closed"});
                    }
                    reply_rx
                        .await
                        .unwrap_or(serde_json::json!({"error": "ProjectQuery response error"}))
                })
            });
        let _ = system_prompt_tx
            .send(spire_core::actors::SystemPromptMessage::Initialize {
                project_tool_caller,
                reply_to: tx,
            })
            .await;
        if let Ok(Ok(())) = rx.await {
            info!("SystemPromptActor initialized");
        }
    }

    // ── Spawn the intent routing actors ──
    // These actors form the user query → intent routing → context injection → LLM prompt pipeline.

    // Spawn the intent router actor (routes user queries to matched intents)
    let (intent_router_tx, _intent_router_handle) =
        system.spawn(IntentRouterActor::new(memory_graph_tx.clone()));

    // ── Tool orchestration ──
    // NOTE: ToolOrchestrator is spawned later (after Transport + ToolRouter).

    // ── Spawn the TransportActor (replaces old Arc<Mutex<Transport>>) ──
    let (transport_tx, _transport_handle) = system.spawn(TransportActor::new());

    // Set the transport actor's own sender so the reader task can send messages back
    let transport_tx_clone = transport_tx.clone();
    transport_tx
        .send(TransportMessage::SetSelfTx {
            self_tx: transport_tx_clone,
        })
        .await
        .map_err(|e| format!("Failed to set TransportActor self_tx: {}", e))?;

    // ── Bind the transport early and print the port ──
    // We bind BEFORE the blocking initialization so the extension can discover
    // the port immediately, rather than waiting for the full startup sequence
    // (which includes downloading the ~85MB embedding model from HuggingFace).
    let port = {
        let (tx, rx) = tokio::sync::oneshot::channel::<Result<u16, String>>();
        transport_tx
            .send(TransportMessage::Bind { reply_to: tx })
            .await
            .map_err(|e| format!("Failed to send Bind to TransportActor: {}", e))?;
        rx.await
            .map_err(|e| format!("TransportActor Bind response error: {}", e))?
            .map_err(|e| format!("TransportActor Bind failed: {}", e))?
    };
    if one_shot.is_none() {
        // The extension discovers the port from this line, so it is the server's protocol — and a
        // one-shot run keeps stdout to the JSON answer alone.
        println!("SPIRE_PORT={}", port);
    }
    info!(
        "Spire Core transport bound to port {}. Extension can connect now.",
        port
    );

    // ── Accept the extension's TCP connection immediately ──
    // We accept BEFORE the blocking initialization so that:
    // 1. The extension's TCP connection doesn't hang in the backlog
    // 2. The transport writer is available for sending progress notifications
    //    during the SystemActor initialization
    //
    // A one-shot run has nobody to accept from: its request goes straight to the coordinator below,
    // and `accept()` is a call that *waits* for a client — so doing it here would be a process waiting
    // for a socket nobody is going to open, which is a hang with no output at all.
    if one_shot.is_none() {
        let (tx, rx) = tokio::sync::oneshot::channel::<Result<(), String>>();
        transport_tx
            .send(TransportMessage::Accept { reply_to: tx })
            .await
            .map_err(|e| format!("Failed to send Accept to TransportActor: {}", e))?;
        rx.await
            .map_err(|e| format!("TransportActor Accept response error: {}", e))?
            .map_err(|e| format!("TransportActor Accept failed: {}", e))?;
        info!("Spire Core accepted extension connection on port {}.", port);
    }

    // ── Build modules + BuildManager ──
    // Spawn the BuildManager + Cargo module so ALL build dispatch (including
    // the project_* meta-tools) flows through registered build modules. The
    // FFI spawns additional build modules; the standalone
    // binary keeps Cargo as the primary supported runtime.
    let (bm_tx, _bm_handle) = system.spawn(BuildManagerActor::new(memory_graph_tx.clone()));
    {
        use spire_esp32::Actor as _;
        // CMake is the host build system for the C++ components (`ctest`); the
        // ESP-IDF module is registered BY PLATFORM below.
        let (cmake_tx, cmake_rx) =
            tokio::sync::mpsc::channel::<spire_esp32::build::BuildModuleMessage>(8);
        spire_esp32::build::CmakeBuildModule::new().spawn(cmake_rx);
        let (t, r) = tokio::sync::oneshot::channel();
        let _ = cmake_tx
            .send(spire_esp32::build::BuildModuleMessage::DescribeCapabilities { reply_to: t })
            .await;
        if let Ok(cap) = r.await {
            let _ = bm_tx
                .send(BuildManagerMessage::AddModule {
                    capability: cap,
                    module_tx: cmake_tx,
                })
                .await;
        }
    }
    {
        use spire_esp32::Actor as _;
        // The `rs` extension's parser, for the same reason the C++ module is here:
        // `parse_and_store` routes by file extension, and without an owner for `rs`
        // it refuses every Rust file it is handed.
        let (rust_tx, rust_rx) =
            tokio::sync::mpsc::channel::<spire_esp32::build::BuildModuleMessage>(8);
        spire_esp32::build::RustSourceModule::new().spawn(rust_rx);
        let (t, r) = tokio::sync::oneshot::channel();
        let _ = rust_tx
            .send(spire_esp32::build::BuildModuleMessage::DescribeCapabilities { reply_to: t })
            .await;
        if let Ok(cap) = r.await {
            let _ = bm_tx
                .send(BuildManagerMessage::AddModule {
                    capability: cap,
                    module_tx: rust_tx,
                })
                .await;
        }
    }
    {
        use spire_esp32::Actor as _;
        // Registered BY PLATFORM, not by config file. An ESP-IDF project is *also* a CMake
        // project, so claiming `CMakeLists.txt` would replace the cmake module above and send
        // every CMake project down the ESP-IDF path.
        let (idf_tx, idf_rx) =
            tokio::sync::mpsc::channel::<spire_esp32::build::BuildModuleMessage>(8);
        spire_esp32::build::IdfBuildModule::new().spawn(idf_rx);
        // The capability is queried first because the registration carries it: the manager
        // gates `build_flash` on `supports_flash`, and a platform module whose capability was
        // never asked for would have to be given one the manager cannot trust.
        let (t, r) = tokio::sync::oneshot::channel();
        let _ = idf_tx
            .send(spire_esp32::build::BuildModuleMessage::DescribeCapabilities { reply_to: t })
            .await;
        if let Ok(cap) = r.await {
            let _ = bm_tx
                .send(BuildManagerMessage::AddPlatformModule {
                    os: "esp-idf".to_string(),
                    capability: cap,
                    module_tx: idf_tx,
                })
                .await;
        }
    }

    // ── Spawn the project build actor (orchestrates multi-system builds) ──
    // Spawned after the transport so it can push real-time chat notifications
    // to the webview via event/chat/message notifications.
    let (project_build_tx, _project_build_handle) = system.spawn(ProjectBuildActor::new(
        project_query_tx.clone(),
        mcp_client_tx.clone(),
        progress_tx.clone(),
        chat_tx.clone(),
        transport_tx.clone(),
        memory_graph_tx.clone(),
        bm_tx.clone(),
        project_root.clone(),
    ));

    // ── Spawn the project meta-tool actors ──
    // These actors provide project/test, project/check, project/lint,
    // project/format, project/install, and project/add_dependency.
    let (project_test_tx, _project_test_handle) = system.spawn(ProjectTestActor::new(
        project_query_tx.clone(),
        mcp_client_tx.clone(),
        bm_tx.clone(),
    ));
    let (project_lint_tx, _project_lint_handle) = system.spawn(ProjectLintActor::new(
        project_query_tx.clone(),
        mcp_client_tx.clone(),
        bm_tx.clone(),
    ));
    let (project_install_tx, _project_install_handle) = system.spawn(ProjectInstallActor::new(
        project_query_tx.clone(),
        mcp_client_tx.clone(),
        bm_tx.clone(),
    ));

    // ── Spawn the ToolRouterActor (replaces old ToolDispatcher) ──
    // The ToolRouterActor routes tool calls by prefix matching:
    //   - Extension tools: workspace/, document/, diagnostics/, git/, symbols/
    //   - Embedded tools: project/, build/, test/, lint/, install/
    //   - MCP tools: (catch-all) everything else
    //
    // The standalone binary does not spawn all in-process core modules, so
    // pass unused dummy channels for those. The BuildManager is real.
    let (dummy_fs_tx, _) = tokio::sync::mpsc::channel::<FilesystemMessage>(8);
    let (dummy_git_tx, _) = tokio::sync::mpsc::channel::<GitMessage>(8);
    let (dummy_process_tx, _) = tokio::sync::mpsc::channel::<ProcessMessage>(8);
    let (dummy_search_tx, _) = tokio::sync::mpsc::channel::<SearchMessage>(8);
    let (dummy_terminal_tx, _) = tokio::sync::mpsc::channel::<TerminalMessage>(8);
    let (dummy_rag_tx, _) = tokio::sync::mpsc::channel::<spire_core::actors::rag::RagMessage>(8);
    let tool_registry = build_default_registry(
        transport_tx.clone(),
        project_query_tx.clone(),
        Some(project_build_tx.clone()),
        Some(project_test_tx.clone()),
        Some(project_lint_tx.clone()),
        Some(project_install_tx.clone()),
        // Standalone binary: in-process core modules are unused (MCP catch-all).
        dummy_fs_tx,
        dummy_git_tx,
        dummy_process_tx,
        dummy_search_tx,
        dummy_terminal_tx,
        bm_tx,
        dummy_rag_tx,
    )
    .await
    .expect("build tool registry");
    // `platform/write`, `platforms/reload` and `capabilities/add` all bind the graph the CLI's
    // startup phase read the catalogue and the vocabulary overlay out of.
    spire_esp32::actors::register_platform_write(&tool_registry, memory_graph_tx.clone())
        .expect("register platform write");
    spire_esp32::actors::register_platform_reload(&tool_registry, memory_graph_tx.clone())
        .expect("register platform reload");
    spire_esp32::actors::register_capability_add(&tool_registry, memory_graph_tx.clone())
        .expect("register capability add");
    let (tool_router_tx, _tool_router_handle) =
        system.spawn(ToolRouterActor::new(tool_registry, mcp_client_tx.clone()));

    // Spawn the tools actor with the tool router sender
    let (tools_tx, _tools_handle) = system.spawn(ToolsActor::new(tool_router_tx.clone()));

    // Spawn the tool orchestrator actor (executes tools and tool chains)
    // Must be spawned AFTER TransportActor + ToolRouterActor + MCP client + LLM.
    let (tool_orchestrator_tx, _tool_orchestrator_handle) = system.spawn(ToolOrchestrator::new(
        memory_graph_tx.clone(),
        transport_tx.clone(),
        mcp_client_tx.clone(),
        llm_tx.clone(),
        tool_router_tx.clone(),
    ));

    // Spawn the plan orchestrator actor (creates and executes multi-step plans)
    let (plan_orchestrator_tx, _plan_orchestrator_handle) = system.spawn(PlanOrchestrator::new(
        memory_graph_tx.clone(),
        llm_tx.clone(),
        tool_orchestrator_tx.clone(),
        chat_tx.clone(),
        transport_tx.clone(),
    ));

    // ── Subscribe to progress updates BEFORE SystemActor initialization ──
    // We subscribe synchronously here (not in a spawned task) to ensure the
    // broadcast receiver is registered before the SystemActor starts sending
    // progress updates during initialization. Otherwise, the first few updates
    // would be lost (broadcast channel only keeps messages for active receivers).
    let progress_rx = {
        let (subscribe_tx, subscribe_rx) = tokio::sync::oneshot::channel::<
            tokio::sync::broadcast::Receiver<spire_core::actors::ProgressUpdate>,
        >();
        if progress_tx
            .send(spire_core::actors::ProgressMessage::Subscribe {
                reply_to: subscribe_tx,
            })
            .await
            .is_ok()
        {
            subscribe_rx.await.ok()
        } else {
            None
        }
    };

    // ── Forward progress updates to the extension as JSON-RPC notifications ──
    // This is spawned as a background task that reads from the broadcast receiver
    // and forwards each update to the extension via the transport.
    if let Some(progress_rx) = progress_rx {
        let transport_tx = transport_tx.clone();
        tokio::spawn(async move {
            let mut rx = progress_rx;
            while let Ok(update) = rx.recv().await {
                let params = serde_json::json!({
                    "taskId": update.task_id,
                    "message": update.message,
                    "percent": update.percent,
                    "status": match update.status {
                        spire_core::actors::ProgressStatus::Running => "running",
                        spire_core::actors::ProgressStatus::Completed => "completed",
                        spire_core::actors::ProgressStatus::Failed => "failed",
                    },
                    "metadata": update.metadata,
                });
                let _ = transport_tx
                    .send(TransportMessage::SendNotification {
                        method: "event/system/progress".to_string(),
                        params,
                    })
                    .await;
            }
        });
    }

    // Clone senders before moving originals into CoordinatorActor
    let mcp_client_tx_for_system = mcp_client_tx.clone();
    let llm_tx_for_system = llm_tx.clone();
    let system_tx_for_system = system_tx.clone();

    // Spawn the coordinator actor with all sub-actor senders
    let (coordinator_tx, _coordinator_handle) = system.spawn(CoordinatorActor::new(
        chat_tx,
        tools_tx,
        mcp_client_tx,
        llm_tx,
        system_tx,
        memory_graph_tx.clone(),
        project_query_tx.clone(),
        intent_router_tx.clone(),
        tool_router_tx.clone(),
        plan_orchestrator_tx.clone(),
        transport_tx.clone(),
    ));

    // ── Initialize the SystemActor (drives the full startup state machine) ──
    {
        // Create the embedder (spawn_blocking because CandleEmbedder::new()
        // does blocking I/O via hf_hub to load model weights from cache/network).
        // Timeout so a slow/hanging model download degrades to the no-op
        // embedder instead of blocking startup forever.
        let embedder: Arc<dyn Embedder> = match tokio::time::timeout(
            std::time::Duration::from_secs(45),
            tokio::task::spawn_blocking(CandleEmbedder::new),
        )
        .await
        {
            Ok(Ok(Ok(embedder))) => {
                info!("CandleEmbedder created successfully");
                Arc::new(embedder)
            }
            Ok(Ok(Err(e))) => {
                error!(
                    "Failed to create CandleEmbedder: {}. Running without embeddings.",
                    e
                );
                // Use a no-op embedder so the system can still start
                Arc::new(spire_core::embedder::NoopEmbedder)
            }
            Ok(Err(e)) => {
                error!(
                    "CandleEmbedder creation task panicked: {}. Running without embeddings.",
                    e
                );
                Arc::new(spire_core::embedder::NoopEmbedder)
            }
            Err(_elapsed) => {
                error!("CandleEmbedder creation timed out after 45s. Running without embeddings.");
                Arc::new(spire_core::embedder::NoopEmbedder)
            }
        };

        // Step 1: Set the system actor's own sender (for PhaseEvent messages)
        let _ = system_tx_for_system
            .send(SystemMessage::SetSystemTx {
                system_tx: system_tx_for_system.clone(),
            })
            .await;

        // Step 1b: Set the host actor system (for spawning managed StartupTask
        // children during the startup phases).
        let _ = system_tx_for_system
            .send(SystemMessage::SetActorSystem {
                system: system.clone(),
            })
            .await;

        // Step 2: Send Initialize — the SystemActor will drive the phase chain
        // asynchronously via PhaseEvent messages sent to itself.
        // We do NOT block on the reply here — the phase chain runs in the
        // background and the extension will see progress updates via the
        // broadcast channel.
        let (_tx, rx) =
            tokio::sync::oneshot::channel::<Result<(), spire_core::actors::ActorError>>();
        if system_tx_for_system
            .send(SystemMessage::Initialize {
                coordinator_tx: coordinator_tx.clone(),
                memory_graph_tx: memory_graph_tx.clone(),
                mcp_client_tx: mcp_client_tx_for_system,
                project_sync_tx: project_sync_tx.clone(),
                project_analyzer_tx: project_analyzer_tx.clone(),
                project_query_tx: project_query_tx.clone(),
                llm_tx: llm_tx_for_system,
                progress_tx: progress_tx.clone(),
                embedder,
                data_dir: data_dir.clone(),
                project_root,
                reply_to: _tx,
            })
            .await
            .is_ok()
        {
            // Don't block — the phase chain runs asynchronously.
            // The reply will arrive when all phases complete.
            tokio::spawn(async move {
                match rx.await {
                    Ok(Ok(())) => info!("SystemActor initialization complete"),
                    Ok(Err(e)) => error!("SystemActor initialization failed: {}", e),
                    Err(e) => error!("SystemActor initialization response error: {}", e),
                }
            });
        }
    }

    // Set up the request handler: incoming requests from the extension
    // are forwarded to the coordinator actor.
    let coordinator_tx_clone = coordinator_tx.clone();
    {
        // Create a channel for incoming requests from the transport
        let (handler_tx, mut handler_rx) =
            tokio::sync::mpsc::channel::<IncomingRequestMessage>(256);

        // Spawn a task to forward incoming requests to the coordinator
        let coordinator_tx = coordinator_tx_clone.clone();
        tokio::spawn(async move {
            while let Some(req) = handler_rx.recv().await {
                let coordinator_tx = coordinator_tx.clone();
                tokio::spawn(async move {
                    if let Err(e) = coordinator_tx
                        .send(CoordinatorMessage::HandleRequest {
                            method: req.method,
                            params: req.params,
                            response_tx: req.response_tx,
                        })
                        .await
                    {
                        error!("Failed to send request to coordinator: {}", e);
                    }
                });
            }
        });

        transport_tx
            .send(TransportMessage::SetRequestHandler { handler_tx })
            .await
            .map_err(|e| format!("Failed to set request handler: {}", e))?;
    }

    // Set up the notification handler: incoming notifications from the extension
    // are forwarded to the coordinator actor.
    {
        // Create a channel for incoming notifications from the transport
        let (notification_tx, mut notification_rx) =
            tokio::sync::mpsc::channel::<IncomingNotification>(256);

        // Spawn a task to forward incoming notifications to the coordinator
        // Notifications use the HandleRequest flow (requests without response_tx)
        tokio::spawn(async move {
            while let Some(notification) = notification_rx.recv().await {
                info!(
                    "Received notification: {} (params: {:?})",
                    notification.method, notification.params
                );
                // Notifications are intentionally log-only: they carry no
                // response_tx, so they can't use the HandleRequest flow, and the
                // coordinator has no notification sink. The shipping app (FFI)
                // receives file events via the FileWatcherActor + the
                // `spire_wait_for_event` FFI channel, not transport notifications.
            }
        });

        transport_tx
            .send(TransportMessage::SetNotificationHandler { notification_tx })
            .await
            .map_err(|e| format!("Failed to set notification handler: {}", e))?;

        info!("Notification handler registered for file events");
    }

    info!(
        "Spire Core is ready. Connected on 127.0.0.1:{} for JSON-RPC messages.",
        port
    );

    // ── One request, then exit ──
    // Everything above is why this sits here rather than at the top: the coordinator, the ToolRouter
    // with the real tool registry and the BuildManager, and the LLM actor are all live, so the request
    // runs the same legs the extension's would. What it does not do is wait for a client that is not
    // coming — which is the whole of the difference.
    if let Some(request) = one_shot {
        let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
        let sent = coordinator_tx
            .send(CoordinatorMessage::HandleRequest {
                method: request.method.clone(),
                params: request.params,
                response_tx: reply_tx,
            })
            .await
            .is_ok();
        let answer = if sent {
            reply_rx.await.unwrap_or_else(
                |_| serde_json::json!({ "error": "the coordinator dropped the request" }),
            )
        } else {
            serde_json::json!({ "error": "the coordinator was not available" })
        };
        // The answer, whole: the gaps, the dependencies and the build's report are all in it, and a
        // caller that wants one field pipes it through `jq`.
        println!(
            "{}",
            serde_json::to_string_pretty(&answer).unwrap_or_else(|_| {
                serde_json::json!({ "error": "unprintable answer" }).to_string()
            })
        );
        let ok = answer.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
        // Flush the WAL before the process goes away — a one-shot run writes to the graph too.
        {
            let (tx, rx) = tokio::sync::oneshot::channel::<Result<(), anyhow::Error>>();
            if memory_graph_tx
                .send(spire_core::actors::MemoryGraphMessage::Sync { reply_to: tx })
                .await
                .is_ok()
            {
                let _ = rx.await;
            }
        }
        let _ = coordinator_tx.send(CoordinatorMessage::Shutdown).await;
        std::process::exit(if ok { 0 } else { 1 });
    }

    // ── Wait for shutdown signal ──
    tokio::signal::ctrl_c().await?;
    info!("Shutting down...");

    // Sync/flush the WAL before shutdown.
    // Send Sync directly to the MemoryGraphActor to write a snapshot
    // immediately, bypassing the 2-second debounce delay.
    {
        let (tx, rx) = tokio::sync::oneshot::channel::<Result<(), anyhow::Error>>();

        if memory_graph_tx
            .send(spire_core::actors::MemoryGraphMessage::Sync { reply_to: tx })
            .await
            .is_ok()
        {
            let _ = rx.await;
        }
    }

    // Send shutdown to coordinator
    let _ = coordinator_tx.send(CoordinatorMessage::Shutdown).await;

    info!("Spire Core shut down gracefully");
    Ok(())
}

#[cfg(test)]
mod one_shot_tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    /// **No flag, no request.** The server's own life is untouched: `--mcp` and every other argument
    /// that is not this one is left for whatever reads it next.
    #[test]
    fn the_server_path_is_the_default() {
        assert_eq!(one_shot_from_args(args(&[])), Ok(None));
        assert_eq!(one_shot_from_args(args(&["--mcp"])), Ok(None));
    }

    /// The flag names the tree and the rest of the flags are the door's own — the same names the RPC
    /// takes, spelled as command-line words.
    #[test]
    fn the_flags_become_the_requests_params() {
        let dir = tempfile::tempdir().expect("a temp dir");
        // Canonicalized, as the parser does: `/var` is a symlink to `/private/var` on macOS.
        let root = std::fs::canonicalize(dir.path())
            .expect("the temp dir exists")
            .to_string_lossy()
            .to_string();
        let request = one_shot_from_args(args(&[
            "--build-composition",
            &root,
            "--force",
            "--no-repair",
            "--no-refill",
            "--no-settle",
            "--rounds",
            "3",
        ]))
        .expect("the flags parse")
        .expect("a request");
        assert_eq!(request.method, "createProject/BuildComposition");
        assert_eq!(request.params["rootDir"], serde_json::json!(root));
        assert_eq!(request.params["force"], serde_json::json!(true));
        assert_eq!(request.params["repair"], serde_json::json!(false));
        assert_eq!(request.params["refill"], serde_json::json!(false));
        assert_eq!(request.params["settle"], serde_json::json!(false));
        assert_eq!(request.params["maxRounds"], serde_json::json!(3));

        // The defaults are the pipeline: force absent, settle and repair on, the refill on, the loop's
        // own cap. A refill is a model writing inside a door the caller asked to *build*, so it is on by
        // default only because the whole point of one call is that the ordinary answer is the pipeline.
        let plain = one_shot_from_args(args(&["--build-composition", &root]))
            .expect("the flag parses")
            .expect("a request");
        assert_eq!(plain.params, serde_json::json!({ "rootDir": root }));
    }

    /// A usage mistake is a message, not a server. And a path that is not there is caught before the
    /// actor system starts, because every leg would fail confusingly later.
    #[test]
    fn a_usage_mistake_is_one_line() {
        let missing_value = one_shot_from_args(args(&["--build-composition"]))
            .expect_err("a directory is required");
        assert!(
            missing_value.contains("needs a directory"),
            "{missing_value}"
        );

        let not_a_number =
            one_shot_from_args(args(&["--rounds", "many"])).expect_err("a number is required");
        assert!(not_a_number.contains("not a number"), "{not_a_number}");

        let not_a_tree = one_shot_from_args(args(&["--build-composition", "/no/such/tree/here"]))
            .expect_err("the tree does not exist");
        assert!(
            not_a_tree.contains("/no/such/tree/here"),
            "the mistake names what it could not find: {not_a_tree}"
        );
    }
}

#[cfg(test)]
mod app_scope_tests {
    /// **The standalone binary scopes itself exactly as the host does**, because every
    /// `~/.spire/<app>/…` path — the platform catalogue a build resolves a chip against, the LLM
    /// config, knowledge — is read through `config::app_name()`. A crate rename that missed `main`'s
    /// call would not fail a build; it would re-open the bug this guards: the process silently reads
    /// `~/.spire/spire`, finds no boards and no chips there, resolves no platform, and builds an
    /// ESP-IDF tree with `cmake --build build` instead of `idf.py build`.
    #[test]
    fn the_binary_scopes_itself_as_the_host_does() {
        assert_eq!(env!("CARGO_PKG_NAME"), "spire-esp32");
        spire_core::config::set_app_name(env!("CARGO_PKG_NAME"));
        assert_eq!(spire_core::config::app_name(), "spire-esp32");
    }
}
