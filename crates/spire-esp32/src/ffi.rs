// spire-ffi — C FFI bridge for Swift UI to call the Rust core.

use std::ffi::{CStr, CString};
use std::sync::OnceLock;

use async_trait::async_trait;

use crate::actors::tool_providers::build_default_registry;
use crate::actors::{
    CoordinatorActor, CoordinatorFfiDeps, CoordinatorMessage, FfiSharedState, IntentRouterActor,
    IntentRouterMessage, ProjectAnalyzerActor, ProjectAnalyzerMessage, ProjectQueryActor,
    ProjectQueryMessage, ProjectSyncActor, ProjectSyncMessage, SystemActor, SystemMessage,
};
use crate::subsystems::build::build_manager::{
    BuildEventLogActor, BuildEventLogMessage, BuildManagerActor, BuildManagerMessage,
};
use crate::subsystems::planning::plan_orchestrator::PlanOrchestrator;
use crate::subsystems::planning::plan_orchestrator::PlanOrchestratorMessage;
use crate::subsystems::project::project_build::{ProjectBuildActor, ProjectBuildMessage};
use crate::subsystems::project::project_creation::{ProjectCreationActor, ProjectCreationMessage};
use crate::subsystems::project::project_install::{ProjectInstallActor, ProjectInstallMessage};
use crate::subsystems::project::project_lint::{ProjectLintActor, ProjectLintMessage};
use crate::subsystems::project::project_test::{ProjectTestActor, ProjectTestMessage};
use crate::{
    BuildModuleMessage, CmakeBuildModule, IdfBuildModule, ModuleCapability, RustSourceModule,
};
use spire_core::actors::rag::{RagActor, RagMessage};
use spire_core::actors::tool_providers::ToolRouterActor;
use spire_core::actors::{
    ActorSystem, ChatActor, ChatMessage, LlmActor, LlmMessage, LlmRoleConfigs, McpClientActor,
    McpClientMessage, MemoryGraphActor, MemoryGraphMessage, ProgressActor, ProgressMessage,
    SystemPromptActor, SystemPromptMessage, ToolsActor,
};
use spire_core::build_types::ProjectStructure;
use spire_core::models::embedding::Embedder;
use spire_core::modules::{
    FilesystemMessage, FilesystemModule, GitMessage, GitModule, ProcessMessage, ProcessModule,
    SearchMessage, SearchModule, TerminalMessage, TerminalModule,
};
use spire_core::subsystems::tools::tool_orchestrator::ToolOrchestrator;

/// A sender that is connected to nothing: messages sent to it are dropped.
///
/// Used for actor slots the FFI composition root leaves unwired (e.g. a
/// `transport_tx` whose events no one consumes in the FFI product).
pub(crate) fn dummy_tx<T: Send + 'static>() -> tokio::sync::mpsc::Sender<T> {
    tokio::sync::mpsc::channel::<T>(64).0
}

/// Build an envelope `AttrNode` for a dynamically-typed ("Unknown") node.
fn ffi_attr_unknown(
    subtype: Option<String>,
    name: String,
    description: Option<String>,
    properties: std::collections::HashMap<String, serde_json::Value>,
) -> spire_core::models::memory_graph::AttrNode {
    let now = chrono::Utc::now();
    spire_core::models::memory_graph::AttrNode {
        id: uuid::Uuid::new_v4().to_string(),
        node_type: "Unknown".to_string(),
        subtype,
        name,
        description,
        properties,
        embedding_id: None,
        created_at: now,
        updated_at: now,
        version: 1,
    }
}

/// Spawn a spire-modules Actor and return its message sender.
fn spawn_module<A: spire_actor::Actor>(actor: A) -> tokio::sync::mpsc::Sender<A::Message> {
    let (tx, rx) = tokio::sync::mpsc::channel::<A::Message>(32);
    actor.spawn(rx);
    tx
}

struct AppState {
    coordinator_tx: tokio::sync::mpsc::Sender<CoordinatorMessage>,
    /// Actor-owned UI event stream, pulled by the FFI via `Next` messages.
    /// (Replaces the old `Mutex<Option<broadcast::Receiver>>` cursor, which was
    /// the last interior mutability inside `AppState`.)
    event_stream: tokio::sync::mpsc::Sender<EventStreamMessage>,
    runtime: tokio::runtime::Runtime,
    /// Actor-owned build-event log, drained by the FFI via `Drain` messages.
    /// (Replaces the old static `Arc<Mutex<Vec>>` buffer shared with the
    /// BuildManager's streaming forwarders.)
    build_event_log: tokio::sync::mpsc::Sender<BuildEventLogMessage>,
    /// Wakeup for `spire_wait_for_build_event` (signalled by the log actor).
    build_notify: std::sync::Arc<tokio::sync::Notify>,
}

// `AppState` is `Send + Sync` by construction: its fields are all `Sender`s,
// `Runtime`, `Handle`, and `Arc<Notify>` — every one `Send + Sync`. The manual
// `unsafe impl Send/Sync` that used to sit here was therefore unnecessary — and
// an unnecessary `unsafe` is one more thing a reader has to trust without proof.
// The compiler now proves it, and the absence of any `Mutex` inside `AppState`
// is what lets it live in a plain `OnceLock` below.

/// The process-global `AppState`, initialized exactly once.
///
/// This is the one place a process-global is unavoidable: the C ABI entry
/// points are free functions with no `self`/context to thread the runtime
/// through, so the handle the Swift UI calls into must be reachable from them
/// for the process lifetime. It is deliberately a `OnceLock` (not
/// `Lazy<Mutex<Option<..>>>`): there is no `spire_shutdown`, so the state is
/// absent until init and present forever after — exactly `OnceLock`'s structure —
/// and after init every access is a lock-free read of an immutable value.
static STATE: OnceLock<AppState> = OnceLock::new();

/// Messages for the actor-owned UI event stream.
enum EventStreamMessage {
    /// Wait up to `timeout` for the next event; replies with `None` on timeout
    /// or when the broadcast channel has closed.
    Next {
        timeout: std::time::Duration,
        reply_to: tokio::sync::oneshot::Sender<Option<String>>,
    },
}

/// Owns the file-watcher event broadcast receiver the UI pulls from via
/// `spire_wait_for_event`.
///
/// Same structure as `BuildEventLogActor`: the FFI holds only this actor's sender,
/// so `AppState` carries no interior mutability. A `broadcast::Receiver` is a
/// cursor (`recv` wants `&mut self`), which is why it lives in an actor rather
/// than in the immutable `OnceLock<AppState>`.
struct EventStreamActor {
    receiver: tokio::sync::broadcast::Receiver<String>,
}

impl EventStreamActor {
    fn new(receiver: tokio::sync::broadcast::Receiver<String>) -> Self {
        Self { receiver }
    }
}

#[async_trait]
impl crate::Actor for EventStreamActor {
    type Message = EventStreamMessage;

    async fn handle(&mut self, msg: Self::Message) {
        match msg {
            EventStreamMessage::Next { timeout, reply_to } => {
                let next = match tokio::time::timeout(timeout, self.receiver.recv()).await {
                    Ok(Ok(message)) => Some(message),
                    _ => None,
                };
                let _ = reply_to.send(next);
            }
        }
    }
}

fn init_tracing() {
    use tracing_subscriber::EnvFilter;
    let log_dir = spire_core::config::config_dir().join("logs");
    let _ = std::fs::create_dir_all(&log_dir);
    let log_path = log_dir.join("spire-ui.log");
    let log_file = match std::fs::File::create(&log_path) {
        Ok(f) => f,
        Err(_) => return,
    };
    let (writer, guard) = tracing_appender::non_blocking(log_file);
    std::mem::forget(guard);
    // Honor `RUST_LOG`, like the standalone binary, so this crate's `debug!`
    // traces (including the full `serialize_analysis` subproject dump) can be
    // turned on when the dylib is loaded by the app. Without it the filter is
    // fixed at `info` and every debug trace is unreachable. The default stays
    // `info`, matching the previous behavior.
    let _ = tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| {
            EnvFilter::new("info").add_directive(
                "rust_mcp_sdk::mcp_runtimes::client_runtime=off"
                    .parse()
                    .expect("valid filter directive"),
            )
        }))
        .with_writer(writer)
        .with_ansi(false)
        .try_init();
}

/// Query a build module's capability via DescribeCapabilities.
///
/// A module that does not answer gets a **negative** capability naming it: every operation the
/// manager gates on a `supports_*` flag is then refused with a real message, instead of the
/// registration failing and the module quietly becoming unroutable.
async fn describe_module(
    cap_name: &str,
    module_tx: &tokio::sync::mpsc::Sender<BuildModuleMessage>,
) -> ModuleCapability {
    let (t, r) = tokio::sync::oneshot::channel();
    let _ = module_tx
        .send(BuildModuleMessage::DescribeCapabilities { reply_to: t })
        .await;
    match r.await {
        Ok(cap) => cap,
        Err(_) => {
            tracing::warn!("describe_module: no capability response from '{cap_name}'");
            ModuleCapability {
                name: cap_name.to_string(),
                config_files: vec![],
                build_system: cap_name.to_string(),
                language: "".to_string(),
                source_extensions: vec![],
                supports_clean: false,
                supports_lint: false,
                supports_format: false,
                supports_fix: false,
                supports_flash: false,
                mcp_servers: vec![],
            }
        }
    }
}

/// Register a build module with the BuildManager and return its capability (so MCP
/// server deps can be collected). Plain async fn (no closure lifetime issues).
async fn register_build_module(
    cap_name: &str,
    module_tx: tokio::sync::mpsc::Sender<BuildModuleMessage>,
    bm_tx: &tokio::sync::mpsc::Sender<BuildManagerMessage>,
) -> ModuleCapability {
    let cap = describe_module(cap_name, &module_tx).await;
    let _ = bm_tx
        .send(BuildManagerMessage::AddModule {
            capability: cap.clone(),
            module_tx,
        })
        .await;
    cap
}

fn init_actor_system() {
    // `get_or_init` runs `build_app_state` exactly once even if several threads
    // race into the C ABI at startup, so no separate init flag or lock is needed.
    let _ = STATE.get_or_init(build_app_state);
}

fn build_app_state() -> AppState {
    // Name the application before anything resolves a config path — the library
    // cannot know it, and the config dir is scoped by it — then adopt a
    // pre-scope `~/.spire/*` layout into that scope, once.
    //
    // Both must precede `init_tracing`, which is what first *creates* a
    // directory under the scope: the adoption moves entries by `rename` and
    // skips any whose destination already exists.
    spire_core::config::set_app_name(env!("CARGO_PKG_NAME"));
    let adopted = spire_core::config::migrate_legacy_layout();

    init_tracing();
    tracing::info!("Spire FFI: startup (no project opened yet)");
    if !adopted.is_empty() {
        tracing::info!(
            "Spire FFI: adopted pre-scope config into {}: {:?}",
            spire_core::config::config_dir().display(),
            adopted
        );
    }

    let runtime = tokio::runtime::Runtime::new().expect("tokio");

    // Create the embedding model OUTSIDE the tokio runtime. CandleEmbedder's
    // Hugging Face fallback uses hf-hub's blocking client (HFClientSync), which
    // spins up its own runtime and panics with "Cannot start a runtime from
    // within a runtime" when called from inside ours (observed at startup).
    let rag_embedder: std::sync::Arc<dyn Embedder> =
        match spire_core::embedder::CandleEmbedder::new() {
            Ok(e) => std::sync::Arc::new(e),
            Err(_) => std::sync::Arc::new(spire_core::embedder::NoopEmbedder)
                as std::sync::Arc<dyn Embedder>,
        };

    let build_notify = std::sync::Arc::new(tokio::sync::Notify::new());
    let (coord_tx, event_stream_tx, build_event_log_tx) = runtime.block_on(async {
        // Event broadcast channel: the file-watcher forwarder publishes
        // file-change events here; the UI consumes them via spire_wait_for_event.
        let (event_tx, event_rx) = tokio::sync::broadcast::channel::<String>(256);
        let system = std::sync::Arc::new(ActorSystem::new());
        // Actor-owned UI event stream: a `broadcast::Receiver` is a cursor, so it
        // lives in an actor the FFI pulls one event at a time from via `Next`.
        let (event_stream_tx, _event_stream_handle) =
            system.spawn(EventStreamActor::new(event_rx));

        // ── Core actors ──
        let (chat_tx, _) = system.spawn(ChatActor::new());
        let (progress_tx, _) = system.spawn(ProgressActor::new());
        let (mcp_client_tx, _) = system.spawn(McpClientActor::with_progress(progress_tx.clone()));
        let (system_tx, _) = system.spawn(SystemActor::new());
        // Host actor system + self sender for the SystemActor's startup phases
        // (it spawns managed StartupTask children only when Initialize runs).
        let system_self_tx = system_tx.clone();
        let _ = system_self_tx
            .send(SystemMessage::SetSystemTx {
                system_tx: system_self_tx.clone(),
            })
            .await;
        let _ = system_self_tx
            .send(SystemMessage::SetActorSystem {
                system: system.clone(),
            })
            .await;
        let (memory_graph_tx, _) = system.spawn(MemoryGraphActor::new());
        // The embedder is a shared service: registered once, resolved by any
        // actor that needs it (RAG, graph semantic search, future tools).
        let registry = system.registry().clone();
        let _ = registry.register_service(
            "embedder",
            std::sync::Arc::new(spire_core::actors::rag::EmbedderService(rag_embedder.clone())),
        );
        // ── KnowledgeStore: a SECOND SeleneDB instance at ~/.spire/knowledge ──
        // User-level and shared across projects. The RAG actor's data plane
        // (rag_domain/rag_source/rag_chunk) lives here; the project graph
        // (`memory_graph_tx`) only keeps provenance edges.
        let (knowledge_graph_tx, _) = system.spawn(MemoryGraphActor::new());
        {
            use spire_core::actors::MemoryGraphMessage as MgMsg;
            use spire_core::config::knowledge_dir;
            let dir = knowledge_dir();
            let _ = std::fs::create_dir_all(&dir);
            let (t, r) = tokio::sync::oneshot::channel();
            let _ = knowledge_graph_tx.send(MgMsg::Initialize { data_dir: dir.clone(), reply_to: t }).await;
            if let Ok(Ok(())) = r.await {
                tracing::info!("KnowledgeStore initialized at {}", dir.display());
            } else {
                tracing::warn!("KnowledgeStore init failed at {}", dir.display());
            }
            let (t, r) = tokio::sync::oneshot::channel();
            let _ = knowledge_graph_tx
                .send(MgMsg::InitializeEmbedder {
                    model_path: None,
                    embedder: Some(rag_embedder.clone()),
                    reply_to: t,
                })
                .await;
            let _ = r.await;
        }

        // ── LibraryGraph: the component library's own store (`<libraryRoot>/.spire/data`) ──
        // Foundation shows the library's components — contract state, last edit, gate — before any
        // project is open, so their specs need a handle of their own: the project graph is only
        // initialised by `project/open`, and the library's specs + edit history live in the
        // library's own store rather than in any application's. Read-only in practice (the
        // coordinator only sends reads through it) and opened **lazily** by the coordinator (see
        // `CoordinatorActor::component_graph_for`): a SeleneDB store takes one exclusive writer
        // lock, so opening it here would collide with `project/open` on the library itself.
        let (library_graph_tx, _) = system.spawn(MemoryGraphActor::new());
        {
            use spire_core::actors::MemoryGraphMessage as MgMsg;
            // The embedder does not depend on the store, and reading component records needs no
            // real one; setting it now keeps the lazy open down to a single `Initialize`.
            let (t, r) = tokio::sync::oneshot::channel();
            let _ = library_graph_tx
                .send(MgMsg::InitializeEmbedder {
                    model_path: None,
                    embedder: Some(std::sync::Arc::new(spire_core::embedder::NoopEmbedder)
                        as std::sync::Arc<dyn spire_core::models::embedding::Embedder>),
                    reply_to: t,
                })
                .await;
            let _ = r.await;
        }

        // ── The capability overlay ──
        // A person's `capabilities.yaml`, before anything resolves a capability name. The CLI does
        // this in `VocabularyInstallPhase`; the FFI never sends `SystemMessage::Initialize`, so it
        // installs here — and the seed below reads the vocabulary to sort a board's names into known
        // and unknown, so a name the overlay adds has to be in force by then. `install_and_report`
        // logs every outcome and never fails the boot: absent is the normal case.
        let _ = crate::capability_overlay::install_and_report();

        // ── Seed the platform + capability graph ──
        // The registry (boards + chips) is user-level, so it belongs in the shared knowledge store
        // rather than a project graph. The CLI runs this through `PlatformBootstrapPhase`; the FFI
        // never sends `SystemMessage::Initialize` (the phase chain waits for `project/open`), so
        // without this step the app would never write the platform or capability nodes and edges —
        // and the capability seeder would be invisible here. `platform_seed_payload` flattens each
        // entry's capability blocks into the structure `spire-core`'s seeder consumes.
        {
            use spire_core::actors::MemoryGraphMessage as MgMsg;

            // A refused catalogue is not "no boards": the seed is **skipped**, not sent empty —
            // an empty payload would clear the graph's platform nodes and read exactly like a
            // catalogue with no entries. The FFI never sends `SystemMessage::Initialize`, so there
            // is no phase chain to fail here (the CLI's `PlatformBootstrapPhase` returns `Fatal`);
            // the refusal is logged and the graph left as it was.
            // One derivation of the three stores, handed to both the lookup and the block read —
            // see `Platform::load_registry_in`: a second `stores()` read can be answered by a
            // different list, and an entry the lookup found would then seed with no blocks.
            let stores = crate::platform::Platform::stores();
            match crate::platform::Platform::load_registry_in(&stores) {
                Ok(catalogue) => {
                    let platforms: Vec<serde_json::Value> = catalogue
                        .iter()
                        .map(|p| crate::actors::platform_codec::platform_seed_payload_in(p, &stores))
                        .collect();
                    let count = platforms.len();
                    let (t, r) = tokio::sync::oneshot::channel();
                    let _ = knowledge_graph_tx
                        .send(MgMsg::BootstrapPlatforms {
                            platforms,
                            reply_to: t,
                        })
                        .await;
                    match r.await {
                        Ok(Ok(())) => tracing::info!(
                            "KnowledgeStore: platform + capability graph seeded ({count} entries)"
                        ),
                        Ok(Err(e)) => tracing::warn!("KnowledgeStore: platform seed failed: {e}"),
                        Err(e) => {
                            tracing::warn!("KnowledgeStore: platform seed response error: {e}")
                        }
                    }
                }
                Err(e) => tracing::error!(
                    "KnowledgeStore: platform catalogue refused, platform seed skipped: {e}"
                ),
            }
        }

        // ── Seed the foundation intents ──
        // Intents are foundation, not project data: `board/capture`, `chip/capture` and
        // `component/create` must survive opening a different project, so they are compiled into
        // the binary (`platform_tools::*_intent`) and written to the same shared store as the
        // platform catalogue.
        {
            let builtin = [
                crate::actors::platform_tools::board_capture_intent(),
                crate::actors::platform_tools::chip_capture_intent(),
                crate::actors::platform_tools::component_create_intent(),
                crate::actors::platform_tools::application_create_intent(),
            ];
            match crate::actors::startup_phases::seed_intents(&knowledge_graph_tx, &builtin).await {
                Ok(count) => tracing::info!(
                    "KnowledgeStore: foundation intents seeded ({count} intent node(s))"
                ),
                Err(e) => tracing::warn!("KnowledgeStore: foundation intent seed failed: {e}"),
            }
        }

        let _ = registry.register::<MemoryGraphMessage>("knowledge_graph", knowledge_graph_tx.clone());
        // The library's own store, opened lazily by the coordinator's component reads.
        let _ = registry.register::<MemoryGraphMessage>("library_graph", library_graph_tx.clone());
        // RagActor data plane → KnowledgeStore; project store kept for provenance.
        let (rag_tx, _) = system.spawn(RagActor::from_registry(
            // Cloned because `platforms/reload` is bound to the same knowledge store below.
            knowledge_graph_tx.clone(),
            memory_graph_tx.clone(),
            registry.clone(),
        ));
        // Bound to the shared knowledge store, not the project graph: the intents it routes on are
        // the foundation ones seeded there above. Had it stayed on the project graph it would read a
        // store the app never writes intents to (`SystemMessage::Initialize` is sent by the CLI only).
        let (intent_router_tx, _) = system.spawn(IntentRouterActor::new(knowledge_graph_tx.clone()));
        // ── LLM actor (used by ProjectCreation for plan/source generation) ──
        let mut llm_configs = LlmRoleConfigs::default();
        let (llm_tx, _) = system.spawn(LlmActor::new(llm_configs.clone()));

        // ── Register core services in the shared registry ──
        // Child actor systems look these up by name and cache the sender during init.
        let registry = system.registry().clone();
        let _ = registry.register::<RagMessage>("rag", rag_tx.clone());
        let _ = registry.register::<ChatMessage>("chat", chat_tx.clone());
        let _ = registry.register::<ProgressMessage>("progress", progress_tx.clone());
        let _ = registry.register::<McpClientMessage>("mcp_client", mcp_client_tx.clone());
        let _ = registry.register::<SystemMessage>("system", system_tx.clone());
        let _ = registry.register::<MemoryGraphMessage>("memory_graph", memory_graph_tx.clone());
        let _ = registry.register::<IntentRouterMessage>("intent_router", intent_router_tx.clone());
        let _ = registry.register::<LlmMessage>("llm", llm_tx.clone());

        // NOTE: MemoryGraph is initialized per-project via `project/open`
        // (it creates <root>/.spire/data and sends Initialize + InitializeEmbedder).
        // `library_graph` above is NOT initialized here: the coordinator opens
        // <libraryRoot>/.spire/data on the first component access — a read of the
        // record or a write to it (`component_graph_for`) — because a store takes
        // one writer lock, and `project/open` on the library itself needs that
        // store, and releases it again for exactly that case.

        // ── Load persisted global LLM profiles from ~/.spire/<app>/llm-profiles.json ──
        // Shared across all projects — independent of any project's graph. The
        // store keeps named entries plus the role assignment, so all three
        // resolved entries go to the actor in one message.
        {
            llm_configs = spire_core::config::resolve_llm_configs();
            let (ltx, lrx) = tokio::sync::oneshot::channel();
            if llm_tx
                .send(LlmMessage::UpdateConfig {
                    configs: llm_configs.clone(),
                    reply_to: ltx,
                })
                .await
                .is_ok()
            {
                let _ = lrx.await;
            }
        }
        // ── Project actors ──
        let (project_sync_tx, _) = system.spawn(ProjectSyncActor::new());
        let (project_analyzer_tx, _) = system.spawn(ProjectAnalyzerActor::new());
        let (project_query_tx, _) = system.spawn(ProjectQueryActor::new());
        let (system_prompt_tx, _) = system.spawn(SystemPromptActor::new());

        // ── Static build modules + BuildManager ──
        // Spawn each module once at startup, query its capabilities, and
        // register it with the BuildManagerActor's router.
        let (bm_tx, _bm_handle) = system.spawn(BuildManagerActor::new(memory_graph_tx.clone()));
        // Attach the UI event broadcast sender so build operations can stream
        // per-line events (e.g. "Compiling serde") to the Swift event stream.
        let _ = bm_tx
            .send(BuildManagerMessage::SetEventTx {
                event_tx: event_tx.clone(),
            })
            .await;
        // Actor-owned build-event log (replaces the static Arc<Mutex<Vec>> buffer
        // the forwarders + FFI shared). Streaming forwarders push here; the FFI
        // drains it via messages.
        let (build_event_log_tx, _build_event_log_handle) =
            system.spawn(BuildEventLogActor::new(build_notify.clone()));
        let _ = bm_tx
            .send(BuildManagerMessage::SetEventLog {
                event_log_tx: build_event_log_tx.clone(),
            })
            .await;
        let _ = registry.register::<ProjectAnalyzerMessage>("project.analyzer", project_analyzer_tx.clone());
        let _ = registry.register::<ProjectQueryMessage>("project.query", project_query_tx.clone());
        let _ = registry.register::<ProjectSyncMessage>("project.sync", project_sync_tx.clone());
        let _ = registry.register::<BuildManagerMessage>("build.manager", bm_tx.clone());

        // Collect MCP server dependencies declared by each build module.
        let mut module_mcp_servers: Vec<ModuleCapability> = Vec::new();

        // The ESP-IDF module registers BY PLATFORM, not by config file. An ESP-IDF project is
        // *also* a CMake project, so claiming `CMakeLists.txt` would replace the cmake module in the
        // router and send every CMake project in Spire down the ESP-IDF path. Declaring
        // `os: "esp-idf"` routes on what actually differs — the invocation, `idf.py`.
        let idf_module_tx = spawn_module(IdfBuildModule::new());
        let _ = registry.register::<BuildModuleMessage>("build_module_idf", idf_module_tx.clone());
        // Its capability travels with the registration: it is what tells the manager whether a
        // `build_flash` request may be routed here at all.
        let idf_cap = describe_module("esp-idf", &idf_module_tx).await;
        let _ = bm_tx
            .send(BuildManagerMessage::AddPlatformModule {
                os: "esp-idf".to_string(),
                capability: idf_cap.clone(),
                module_tx: idf_module_tx,
            })
            .await;
        // The esp capability, alongside the module it belongs to.
        module_mcp_servers.push(idf_cap);

        let cmake_module_tx = spawn_module(CmakeBuildModule::new());
        let _ = registry.register::<BuildModuleMessage>("build_module_cmake", cmake_module_tx.clone());
        let cap = register_build_module("cmake", cmake_module_tx, &bm_tx).await;
        module_mcp_servers.push(cap);

        // The `rs` extension's parser. Source-only: it declares no config file, so a
        // Cargo project's analysis still belongs to whichever module owns
        // `Cargo.toml` — this one only answers `ParseSourceFile` for `.rs`.
        let rust_source_tx = spawn_module(RustSourceModule::new());
        let _ = registry
            .register::<BuildModuleMessage>("build_module_rust_source", rust_source_tx.clone());
        let cap = register_build_module("rust_source", rust_source_tx, &bm_tx).await;
        module_mcp_servers.push(cap);

        let _ = registry.register::<BuildManagerMessage>("build_manager", bm_tx.clone());

        // ── Provision MCP servers declared by build modules ──
        // Aggregate `mcp_servers` from all registered module capabilities and
        // register them with the MCP client. The McpClientActor will spawn each
        // server subprocess and expose its tools to the LLM.
        {
            use spire_core::subsystems::mcp::mcp_client::McpClientMessage as McpMsg;
            use spire_core::mcp::client::{McpServerConfig, TransportConfig};
            let mut seen: Vec<String> = Vec::new();
            let mut configs: Vec<McpServerConfig> = Vec::new();
            for cap in &module_mcp_servers {
                for dep in &cap.mcp_servers {
                    if seen.contains(&dep.name) {
                        continue;
                    }
                    seen.push(dep.name.clone());
                    let exe = if !dep.command.is_empty() {
                        dep.command.clone()
                    } else if !dep.package.is_empty() {
                        dep.package.clone()
                    } else {
                        continue;
                    };
                    configs.push(McpServerConfig {
                        name: dep.name.clone(),
                        transport: TransportConfig::Stdio {
                            command: exe,
                            args: dep.args.clone(),
                            env: Default::default(),
                        },
                        autostart: dep.autostart,
                        build_type: dep.build_type.clone(),
                    });
                }
            }
            for config in &configs {
                let (t, r) = tokio::sync::oneshot::channel();
                let _ = mcp_client_tx
                    .send(McpMsg::AddConfig {
                        config: config.clone(),
                        reply_to: t,
                    })
                    .await;
                let _ = r.await;
            }
            if !configs.is_empty() {
                let (t, r) = tokio::sync::oneshot::channel();
                let _ = mcp_client_tx
                    .send(McpMsg::ConnectAll { reply_to: t })
                    .await;
                let _ = r.await;
            }
        }

        let fs_tx = spawn_module(FilesystemModule::new());
        let _ = registry.register::<FilesystemMessage>("filesystem", fs_tx.clone());

        // ── ProjectCreationActor — scaffolds new projects / plans changes ──
        // Wire in the LLM for LLM-driven plan generation (with template fallback).
        let mut project_creation = ProjectCreationActor::new(
            fs_tx.clone(),
            bm_tx.clone(),
            mcp_client_tx.clone(),
        );
        // Only wire the LLM when the base entry has a key configured — with an
        // empty key, every request would fail on HTTP and block plan generation.
        // Without llm_tx, the template path is used.
        if !llm_configs.base.api_key.is_empty() {
            project_creation.set_llm(llm_tx.clone());
        }
        // The memory graph is the system's single source of truth — always
        // available, so the AppSpec requirements pass can persist validated
        // specs as graph nodes (linked to their implementation later).
        project_creation.set_memory_graph(memory_graph_tx.clone());
        let (project_creation_tx, _pc_handle) = system.spawn(project_creation);
        let _ = registry
            .register::<ProjectCreationMessage>("project_creation", project_creation_tx.clone());

        let git_tx = spawn_module(GitModule::new());
        let _ = registry.register::<GitMessage>("git", git_tx.clone());

        let process_tx = spawn_module(ProcessModule::new());
        let _ = registry.register::<ProcessMessage>("process", process_tx.clone());

        let search_tx = spawn_module(SearchModule::new());
        let _ = registry.register::<SearchMessage>("search", search_tx.clone());

        let terminal_tx = spawn_module(TerminalModule::new());
        let _ = registry.register::<TerminalMessage>("terminal", terminal_tx.clone());

        // ── Project meta-tool actors (project/build|test|lint|install) ──
        // Spawned once at startup. ProjectBuildActor's root is re-pointed on
        // every project/open via SetProjectRoot (the FFI opens projects
        // dynamically); the others route through ProjectQuery + BuildManager,
        // which are already initialized per-project. Registered in the registry
        // so the coordinator can update them and `tools/call` can dispatch.
        let (project_build_tx, _) = system.spawn(ProjectBuildActor::new(
            project_query_tx.clone(),
            mcp_client_tx.clone(),
            progress_tx.clone(),
            chat_tx.clone(),
            dummy_tx(), // transport_tx — tool events unused in FFI
            memory_graph_tx.clone(),
            bm_tx.clone(),
            std::path::PathBuf::new(), // root set per-project via SetProjectRoot
        ));
        let _ = registry.register::<ProjectBuildMessage>("project.build", project_build_tx.clone());
        let (project_test_tx, _) = system.spawn(ProjectTestActor::new(
            project_query_tx.clone(),
            mcp_client_tx.clone(),
            bm_tx.clone(),
        ));
        let _ = registry.register::<ProjectTestMessage>("project.test", project_test_tx.clone());
        let (project_lint_tx, _) = system.spawn(ProjectLintActor::new(
            project_query_tx.clone(),
            mcp_client_tx.clone(),
            bm_tx.clone(),
        ));
        let _ = registry.register::<ProjectLintMessage>("project.lint", project_lint_tx.clone());
        let (project_install_tx, _) = system.spawn(ProjectInstallActor::new(
            project_query_tx.clone(),
            mcp_client_tx.clone(),
            bm_tx.clone(),
        ));
        let _ = registry.register::<ProjectInstallMessage>("project.install", project_install_tx.clone());

        // ── Tool router + Tools ──
        // Routes tool calls: extension tools → transport; project/* → embedded;
        // filesystem_/git_/process_/search_/terminal_ → core modules;
        // build_ → BuildManager; catch-all → MCP client.
        // The project meta-tools (project/build|test|lint|install) are wired
        // with REAL actor channels above, so tools/call reaches them.
        let tool_registry = build_default_registry(
            dummy_tx(), // transport_tx — tool events unused in FFI
            project_query_tx.clone(),
            Some(project_build_tx.clone()),
            Some(project_test_tx.clone()),
            Some(project_lint_tx.clone()),
            Some(project_install_tx.clone()),
            fs_tx,
            git_tx,
            process_tx,
            search_tx,
            terminal_tx,
            bm_tx.clone(),
            rag_tx.clone(),
        )
        .await
        .expect("build tool registry");
        // `platforms/reload` must re-seed the **knowledge** store: that is where this composer
        // seeds the catalogue (the project graph is not up until a project is opened).
        crate::actors::register_platform_reload(&tool_registry, knowledge_graph_tx.clone())
            .expect("register platform reload");
        let (tool_router_tx, _) = system.spawn(ToolRouterActor::new(tool_registry, mcp_client_tx.clone()));
        let (tools_tx, _) = system.spawn(ToolsActor::new(tool_router_tx.clone()));

        // ── ToolOrchestrator (executes plan steps) ──
        // PlanOrchestrator dispatches each plan step via ToolOrchestrator.
        // The FFI previously wired a dummy channel with no receiver, which
        // made every step dispatch fail with "channel closed". Spawn a real
        // actor so plan steps can actually execute.
        let (tool_orchestrator_tx, _) = system.spawn(ToolOrchestrator::new(
            memory_graph_tx.clone(),
            dummy_tx(), // transport_tx — tool events unused in FFI
            mcp_client_tx.clone(),
            llm_tx.clone(),
            tool_router_tx.clone(),
        ));

        let (t, r) = tokio::sync::oneshot::channel();
        let pq_tx = project_query_tx.clone();
        let project_tool_caller: spire_core::actors::system_prompt::ProjectToolCaller =
            std::sync::Arc::new(move |tool: String, args: serde_json::Value| {
                let tx = pq_tx.clone();
                Box::pin(async move {
                    let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
                    if tx
                        .send(crate::subsystems::project::project_query::ProjectQueryMessage::CallTool {
                            tool,
                            args,
                            reply_to: reply_tx,
                        })
                        .await
                        .is_err()
                    {
                        return serde_json::json!({"error": "ProjectQuery channel closed"});
                    }
                    reply_rx.await
                        .unwrap_or(serde_json::json!({"error": "ProjectQuery response error"}))
                })
            });
        let _ = system_prompt_tx
            .send(SystemPromptMessage::Initialize {
                project_tool_caller,
                reply_to: t,
            })
            .await;
        let _ = r.await;

        // ── PlanOrchestrator (used by plan/create RPC) ──
        // Wire it with real channels so `plan/create` doesn't fall into the
        // "PlanOrchestrator not available" error branch. Step execution uses
        // the real ToolOrchestrator spawned above.
        let (plan_orchestrator_tx, _) = system.spawn(PlanOrchestrator::new(
            memory_graph_tx.clone(),
            llm_tx.clone(),
            tool_orchestrator_tx.clone(),
            chat_tx.clone(),
            dummy_tx(), // transport_tx — plan widget push is unused in FFI
        ));
        let _ = registry.register::<PlanOrchestratorMessage>("planning.orchestrator", plan_orchestrator_tx.clone());

        // ── Coordinator ──
        let (coord_tx, _) = system.spawn(CoordinatorActor::new(
            chat_tx.clone(),
            tools_tx,
            mcp_client_tx.clone(),
            llm_tx.clone(),
            system_tx,
            memory_graph_tx.clone(),
            project_query_tx.clone(),
            intent_router_tx,
            tool_router_tx,
            plan_orchestrator_tx, // real PlanOrchestrator channel
            dummy_tx(),           // transport_tx — tool events unused in FFI
        ));

        // ── The pane's activity log is the build event log ──
        // One ordered timeline: a model writing a file, the compiler answering it, and the tests
        // that decide are the same sequence of moments, so they are pushed through the same queue
        // the build streams instead of a second channel nobody orders against it. Attached before
        // any request can be routed, so a run is never half-logged.
        let _ = coord_tx
            .send(CoordinatorMessage::SetActivitySink {
                tx: build_event_log_tx.clone(),
            })
            .await;

        // ── Register internal spire tools ──
        {
            use rust_mcp_schema::{Tool, ToolInputSchema};
            use spire_core::subsystems::mcp::mcp_client::McpClientMessage as McpMsg;
            let internal_tools = vec![
                Tool {
                    name: "system/status".into(),
                    description: Some("Get system status".into()),
                    input_schema: ToolInputSchema::new(vec![], None, None),
                    annotations: None,
                    execution: None,
                    icons: vec![],
                    meta: None,
                    output_schema: None,
                    title: None,
                },
                Tool {
                    name: "chat/getActive".into(),
                    description: Some("Get active chat".into()),
                    input_schema: ToolInputSchema::new(vec![], None, None),
                    annotations: None,
                    execution: None,
                    icons: vec![],
                    meta: None,
                    output_schema: None,
                    title: None,
                },
                Tool {
                    name: "tools/list".into(),
                    description: Some("List all tools".into()),
                    input_schema: ToolInputSchema::new(vec![], None, None),
                    annotations: None,
                    execution: None,
                    icons: vec![],
                    meta: None,
                    output_schema: None,
                    title: None,
                },
            ];
            let (t, r) = tokio::sync::oneshot::channel();
            let _ = mcp_client_tx
                .send(McpMsg::SetInternalTools {
                    tools: internal_tools,
                    reply_to: t,
                })
                .await;
            let _ = r.await;
        }

        // ── Initialize project actors + run analysis ──
        // Give MCP servers a moment to connect
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;

        // Init ProjectAnalyzer with MCP client channel
        let (t, r) = tokio::sync::oneshot::channel();
        let _ = project_analyzer_tx
            .send(ProjectAnalyzerMessage::Initialize {
                mcp_client_tx: mcp_client_tx.clone(),
                reply_to: t,
            })
            .await;
        let _ = r.await;

        // Route build analysis through the in-process BuildManager.
        let (t, r) = tokio::sync::oneshot::channel();
        let _ = project_analyzer_tx
            .send(ProjectAnalyzerMessage::SetBuildManager {
                build_manager_tx: bm_tx.clone(),
                reply_to: t,
            })
            .await;
        let _ = r.await;

        // NOTE: ProjectQuery + ProjectSync are bootstrapped per-project
        // inside `project/open`.

        // ── File watcher (Phase 3): watch for live FS changes ──
        // Wire the BuildManager sender into ProjectSync first so file events
        // can trigger AST (re)parses (G2/G3) and BuildSystem rebuilds (G4/G5).
        let _ = project_sync_tx
            .send(ProjectSyncMessage::SetBuildManager {
                build_manager_tx: bm_tx.clone(),
            })
            .await;

        // Spawn the FileWatcherActor (a plain Actor, not a ChildActorSystem) and
        // bridge its debounced batches into ProjectSyncMessage::FileChanged.
        let (file_watcher_tx, _fw_handle) = system
            .spawn(spire_core::subsystems::tools::file_watcher::FileWatcherActor::new());
        let _ = registry.register::<spire_core::subsystems::tools::file_watcher::FileWatcherMessage>(
            "tools.watcher", file_watcher_tx.clone());
        let (watcher_out_tx, mut watcher_out_rx) =
            tokio::sync::mpsc::channel::<spire_core::subsystems::tools::file_watcher::FileChangeNotification>(16);
        let project_sync_tx_for_watcher = project_sync_tx.clone();
        let event_tx_for_events = event_tx.clone();
        tokio::spawn(async move {
            while let Some(notification) = watcher_out_rx.recv().await {
                use spire_core::subsystems::tools::file_watcher::FileChangeKind;
                use crate::subsystems::project::project_sync::ChangeType;
                let events: Vec<(ChangeType, String)> = match notification {
                    spire_core::subsystems::tools::file_watcher::FileChangeNotification::Batch { batch } => {
                        batch
                            .events
                            .iter()
                            .filter_map(|e| {
                                let ct = match e.kind {
                                    FileChangeKind::Create => ChangeType::Created,
                                    FileChangeKind::Modify => ChangeType::Modified,
                                    FileChangeKind::Remove => {
                                        ChangeType::Deleted
                                    }
                                    FileChangeKind::Rename
                                    | FileChangeKind::Other(_) => return None,
                                };
                                Some((ct, e.path.to_string_lossy().to_string()))
                            })
                            .collect()
                    }
                    // Bootstrap already populated the tree; the watcher's
                    // InitialScan is intentionally ignored to avoid duplicates.
                    spire_core::subsystems::tools::file_watcher::FileChangeNotification::InitialScan { .. } => {
                        Vec::new()
                    }
                };
                for (ct, path) in events {
                    // Publish to the UI event stream (consumed via spire_wait_for_event).
                    let kind = match ct {
                        ChangeType::Created => "created",
                        ChangeType::Modified => "modified",
                        ChangeType::Deleted => "deleted",
                    };
                    let payload =
                        serde_json::json!({ "kind": kind, "path": path }).to_string();
                    let _ = event_tx_for_events.send(payload);
                    let _ = project_sync_tx_for_watcher
                        .send(ProjectSyncMessage::FileChanged { change_type: ct, path })
                        .await;
                }
            }
        });

        // NOTE: StartWatching is deferred to `project/open` (per-project root).
        // Register in the registry for programmatic access.
        let _ = registry.register::<spire_core::subsystems::tools::file_watcher::FileWatcherMessage>(
            "file_watcher",
            file_watcher_tx.clone(),
        );

        // ── App-only dispatch deps for the coordinator ──
        // The FFI-inline RPC handlers (project/open, createProject/*, rag/*, …)
        // now live in the single CoordinatorActor router. Hand it the typed senders
        // it needs (rather than the stringly-typed registry) plus the shared state,
        // so those handlers resolve their actors through concrete channels and
        // remember the opened project / analysis. The standalone binary never sends
        // this — its extension flow uses the tools/ methods.
        let ffi_state = FfiSharedState {
            project_root: std::sync::Mutex::new(None),
            analysis: std::sync::Mutex::new(None),
            watcher_out_tx: watcher_out_tx.clone(),
        };
        let ffi_deps = CoordinatorFfiDeps {
            memory_graph_tx: memory_graph_tx.clone(),
            knowledge_graph_tx: knowledge_graph_tx.clone(),
            library_graph_tx: library_graph_tx.clone(),
            project_query_tx: project_query_tx.clone(),
            project_creation_tx: project_creation_tx.clone(),
            project_analyzer_tx: project_analyzer_tx.clone(),
            project_build_tx: project_build_tx.clone(),
            project_sync_tx: project_sync_tx.clone(),
            tools_watcher_tx: file_watcher_tx.clone(),
            rag_tx: rag_tx.clone(),
        };
        let _ = coord_tx
            .send(CoordinatorMessage::SetFfiDeps {
                deps: Box::new(ffi_deps),
                state: Box::new(ffi_state),
            })
            .await;

        (coord_tx, event_stream_tx, build_event_log_tx)
    });

    tracing::info!("Spire FFI: ready (analysis=unopened)");
    AppState {
        coordinator_tx: coord_tx,
        event_stream: event_stream_tx,
        runtime,
        build_event_log: build_event_log_tx,
        build_notify,
    }
}

/// Serialize a `ProjectAnalysis` into the Swift-expected JSON structure
/// (project name, root, languages, buildSystems, architecture, subprojects, fileTree).
/// Find a directory node in the file tree by its relative path ("" = root).
/// Populate first-class BuildTarget / Dependency / Platform nodes into the
/// graph for every BuildSystem discovered during analysis.
///
/// `project/open` bootstraps BuildSystem nodes with generic metadata, but the
/// rich metadata (targets/deps/platforms from BuildManager) is needed so
/// `project/getBuildTarget` can traverse the graph. This helper creates the
/// same node/edge structures as `rebuild_build_systems` in project_sync:
///   BuildTarget  — subtype "BuildTarget", BelongsTo → BuildSystem
///   Dependency   — subtype "Dependency", BelongsTo → BuildSystem, DEPENDS_ON ← target
///   Platform     — subtype "Platform", BelongsTo → BuildSystem
pub(crate) async fn populate_target_graph(
    memory_graph_tx: tokio::sync::mpsc::Sender<MemoryGraphMessage>,
    build_systems: &[spire_core::analyzer::models::BuildMetadata],
) -> anyhow::Result<()> {
    use spire_core::models::memory_graph::{RelationshipInput, RelationshipType};

    let mg_tx = memory_graph_tx;

    // Map config_file → BuildSystem node id (from the bootstrap).
    let (t, r) = tokio::sync::oneshot::channel();
    let _ = mg_tx
        .send(MemoryGraphMessage::QueryAttrNodes {
            node_type: Some("Unknown".to_string()),
            subtype: Some("BuildSystem".to_string()),
            name: None,
            limit: None,
            reply_to: t,
        })
        .await;
    let bs_nodes = r.await.ok().and_then(|r| r.ok()).unwrap_or_default();
    let mut bs_by_config: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();
    for n in &bs_nodes {
        if let Some(cfg) = n.get("config_file").and_then(|v| v.as_str()) {
            bs_by_config.insert(cfg.to_string(), n.id().to_string());
        }
    }

    for meta in build_systems {
        let config_file = meta
            .config_files
            .first()
            .cloned()
            .unwrap_or_else(|| "CMakeLists.txt".to_string());
        let Some(bs_id) = bs_by_config.get(&config_file).cloned() else {
            continue;
        };

        // BuildTarget nodes
        let mut target_ids: std::collections::HashMap<String, String> =
            std::collections::HashMap::new();
        for tgt in &meta.targets {
            let (t, r) = tokio::sync::oneshot::channel();
            let _ = mg_tx
                .send(MemoryGraphMessage::StoreAttrNode {
                    node: ffi_attr_unknown(
                        Some("BuildTarget".to_string()),
                        format!("{}-{}", config_file.replace('/', "-"), tgt.name),
                        Some(format!("Build target {} ({:?})", tgt.name, tgt.kind)),
                        {
                            let mut m = std::collections::HashMap::new();
                            m.insert("name".to_string(), serde_json::json!(tgt.name));
                            m.insert(
                                "kind".to_string(),
                                serde_json::json!(tgt.kind.first().cloned().unwrap_or_default()),
                            );
                            m.insert("config_file".to_string(), serde_json::json!(config_file));
                            m
                        },
                    ),
                    reply_to: t,
                })
                .await;
            if let Ok(Ok(node)) = r.await {
                target_ids.insert(tgt.name.clone(), node.id().to_string());
                let (t, r) = tokio::sync::oneshot::channel();
                let _ = mg_tx
                    .send(MemoryGraphMessage::CreateRelationship {
                        rel: RelationshipInput {
                            edge_type: RelationshipType::BelongsTo,
                            from_id: node.id().to_string(),
                            to_id: bs_id.clone(),
                            properties: None,
                            weight: None,
                        },
                        reply_to: t,
                    })
                    .await;
                let _ = r.await;
            }
        }

        // Dependency nodes (deduped)
        for dep in &meta.dependencies {
            let (t, r) = tokio::sync::oneshot::channel();
            let _ = mg_tx
                .send(MemoryGraphMessage::StoreAttrNode {
                    node: ffi_attr_unknown(
                        Some("Dependency".to_string()),
                        format!("dep-{}", dep.name.replace('/', "-")),
                        Some(format!("Dependency {}", dep.name)),
                        {
                            let mut m = std::collections::HashMap::new();
                            m.insert("name".to_string(), serde_json::json!(dep.name));
                            if let Some(v) = &dep.version_req {
                                m.insert("version".to_string(), serde_json::json!(v));
                            }
                            m
                        },
                    ),
                    reply_to: t,
                })
                .await;
            if let Ok(Ok(dep_node)) = r.await {
                // Dependency belongs to the BuildSystem
                let (t, r) = tokio::sync::oneshot::channel();
                let _ = mg_tx
                    .send(MemoryGraphMessage::CreateRelationship {
                        rel: RelationshipInput {
                            edge_type: RelationshipType::BelongsTo,
                            from_id: dep_node.id().to_string(),
                            to_id: bs_id.clone(),
                            properties: None,
                            weight: None,
                        },
                        reply_to: t,
                    })
                    .await;
                let _ = r.await;
                // Every target DEPENDS_ON this dependency
                for (tgt_name, tgt_id) in &target_ids {
                    let (t, r) = tokio::sync::oneshot::channel();
                    let _ = mg_tx
                        .send(MemoryGraphMessage::CreateRelationship {
                            rel: RelationshipInput {
                                edge_type: RelationshipType::Custom("DEPENDS_ON".to_string()),
                                from_id: tgt_id.clone(),
                                to_id: dep_node.id().to_string(),
                                properties: None,
                                weight: None,
                            },
                            reply_to: t,
                        })
                        .await;
                    let _ = r.await;
                    let _ = tgt_name;
                }
            }
        }

        // Platform nodes
        for p in &meta.platform_targets {
            let (t, r) = tokio::sync::oneshot::channel();
            let _ = mg_tx
                .send(MemoryGraphMessage::StoreAttrNode {
                    node: ffi_attr_unknown(
                        Some("Platform".to_string()),
                        format!("platform-{}", p.replace('/', "-")),
                        Some(format!("Platform {}", p)),
                        {
                            let mut m = std::collections::HashMap::new();
                            m.insert("name".to_string(), serde_json::json!(p));
                            m
                        },
                    ),
                    reply_to: t,
                })
                .await;
            if let Ok(Ok(p_node)) = r.await {
                let (t, r) = tokio::sync::oneshot::channel();
                let _ = mg_tx
                    .send(MemoryGraphMessage::CreateRelationship {
                        rel: RelationshipInput {
                            edge_type: RelationshipType::BelongsTo,
                            from_id: p_node.id().to_string(),
                            to_id: bs_id.clone(),
                            properties: None,
                            weight: None,
                        },
                        reply_to: t,
                    })
                    .await;
                let _ = r.await;
            }
        }
    }
    Ok(())
}

/// The files that say "this directory **is** the project root, not a wrapper around one".
///
/// Mirrors what the build modules register as their own `config_files`, because "is this directory
/// a project?" and "which module claims it?" should not be two different answers. `Cargo.toml`
/// alone was the original answer, and it is what made an ESP-IDF project open as `main/`: a
/// component library's root holds one non-hidden subdirectory — `main/`, the build harness — and
/// a check that only knew `Cargo.toml` descended straight into it.
const PROJECT_ROOT_MARKERS: &[&str] = &[
    "Cargo.toml",
    "CMakeLists.txt",
    "sdkconfig.defaults",
    "package.json",
    "pyproject.toml",
    "go.mod",
    "Makefile",
    "pom.xml",
    "build.gradle",
    "Gemfile",
    "Package.swift",
];

/// Resolve the real project root when the user opens a WRAPPER folder.
///
/// When the chosen directory has no build file of its own but contains
/// exactly one non-hidden subdirectory that does, Spire resolves to that
/// nested project root. This is the classic double-nesting artifact from
/// scaffolding `<name>` into a folder already named `<name>` (e.g.
/// `ai-traps-mcp/ai-traps-mcp`) and made every relative file path resolve to
/// a non-existent file ("Unable to read file").
///
/// A **wrapper** is a directory with no build file and one subdirectory. A directory with a build
/// file is a project, whatever the build system is — see [`PROJECT_ROOT_MARKERS`].
pub(crate) fn resolve_project_root(root: &std::path::Path) -> std::path::PathBuf {
    let mut candidate = root.to_path_buf();
    loop {
        // If the candidate already contains a build file at its own root,
        // it IS the project — stop descending.
        let has_own_build = std::fs::read_dir(&candidate)
            .ok()
            .map(|rd| {
                rd.flatten().any(|e| {
                    e.path().is_file()
                        && PROJECT_ROOT_MARKERS
                            .iter()
                            .any(|m| e.file_name().to_string_lossy() == *m)
                })
            })
            .unwrap_or(false);
        if has_own_build {
            break;
        }
        // Exactly ONE non-hidden subdirectory? Descend (handles nested
        // wrappers, e.g. a→b→c where only c has the build config).
        let subdirs: Vec<std::path::PathBuf> = std::fs::read_dir(&candidate)
            .ok()
            .map(|rd| {
                rd.flatten()
                    .filter(|e| {
                        e.path().is_dir() && !e.file_name().to_string_lossy().starts_with('.')
                    })
                    .map(|e| e.path())
                    .collect()
            })
            .unwrap_or_default();
        if subdirs.len() == 1 {
            candidate = subdirs.into_iter().next().unwrap();
            continue;
        }
        break;
    }
    if candidate != root {
        tracing::info!(
            "resolve_project_root: auto-descended {} → {}",
            root.display(),
            candidate.display()
        );
    }
    candidate
}

pub(crate) fn find_tree_dir<'a>(
    root: &'a spire_core::analyzer::models::DirectoryNode,
    path: &str,
) -> Option<&'a spire_core::analyzer::models::DirectoryNode> {
    if path.is_empty() {
        return Some(root);
    }
    let parts = path.trim_end_matches('/').split('/');
    let mut current = root;
    for part in parts {
        current = current.directories.iter().find(|d| d.name == part)?;
    }
    Some(current)
}

/// Recursively collect all files under a directory as Swift `FileEntry` JSON.
pub(crate) fn collect_tree_files(
    dir: &spire_core::analyzer::models::DirectoryNode,
    out: &mut Vec<serde_json::Value>,
) {
    for f in &dir.files {
        out.push(serde_json::json!({
            "path": f.path,
            "role": f.role,
            "sizeBytes": f.size,
            "language": f.language
        }));
    }
    for sub in &dir.directories {
        collect_tree_files(sub, out);
    }
}

/// A label for a build config that has no name of its own, from the build system that found it.
///
/// The label is the tool a reader would recognise, lowercased — which is not always just
/// `to_lowercase()`: SwiftPM is `swift`, because nobody calls it "swiftpm" out loud.
fn build_system_label(build_system: &str) -> String {
    match build_system {
        "Cargo" => "cargo".to_string(),
        "SwiftPM" | "Xcode" => "swift".to_string(),
        "Make" => "make".to_string(),
        other => other.to_lowercase(),
    }
}

pub(crate) fn serialize_analysis(
    analysis: &crate::subsystems::project::project_analyzer::ProjectAnalysis,
) -> serde_json::Value {
    // The *systems*, in the order the analysis found them — not the build files. An ESP-IDF project
    // has two `CMakeLists.txt` (its own, and a component's), so the raw list reads `CMake · CMake`;
    // and this array is used as a `ForEach` id in the UI, where a duplicate is a dropped row.
    let mut build_systems: Vec<String> = Vec::new();
    for bs in &analysis.build_systems {
        if !build_systems.contains(&bs.build_system) {
            build_systems.push(bs.build_system.clone());
        }
    }
    let languages_json: serde_json::Value = analysis
        .languages
        .iter()
        .map(|l| (l.language.clone(), serde_json::json!(l.file_count)))
        .collect();
    // A **component library**'s `main/` is the build harness, not a subproject.
    //
    // It exists so that `idf.py build` compiles the components above it, and it starts nothing,
    // wires nothing and names no device — a library that grows an application in there is a library
    // nobody can use twice. Listing it makes a fresh library look like it already has one, which is
    // the boundary the type exists to hold.
    //
    // An *application*'s `main/` is the opposite: it is the product, and it stays. Decided by the
    // root's own declared structure, so a directory called `main` in any other project is untouched.
    let idf_library = analysis
        .build_systems
        .iter()
        .any(|bs| bs.structure == spire_core::build_types::ProjectStructure::IdfLibrary);
    // Either ESP-IDF type has the SAME `components/<name>/` layout, so "is this a component?" is asked
    // of both. `idf_library` stays for the one place the two differ — the library's `main/` harness.
    let idf_project = analysis.build_systems.iter().any(|bs| {
        matches!(
            bs.structure,
            spire_core::build_types::ProjectStructure::IdfLibrary
                | spire_core::build_types::ProjectStructure::IdfApplication
        )
    });

    // Build subproject list from build systems
    let mut subprojects: Vec<serde_json::Value> = analysis
        .build_systems
        .iter()
        .filter_map(|bs| {
            // The root of a Cargo WORKSPACE is not itself a subproject — it is
            // an aggregate whose members are expanded below into their own
            // entries (`core`, `rpi5`, `rock3c`). Without this skip, the root
            // BuildMetadata (which carries project_name=None for a workspace,
            // hence "unknown") would also appear as a subproject with path=""
            // and a file list containing EVERY file, cluttering the UI.
            let rel_path0 = bs
                .project_path
                .as_deref()
                .unwrap_or("")
                .trim_matches('/')
                .to_string();
            // The library's build harness — see `idf_library` above.
            if idf_library && rel_path0 == "main" {
                return None;
            }
            // A file **inside** a component — its `test/CMakeLists.txt`, most often — is part of that
            // component rather than a project of its own: ESP-IDF's unit is the component directory,
            // and what a harness does is the component's business. Skipped for the same reason the
            // library's `main/` is, with a second one of its own: a nested file is named by its leaf,
            // so two components that each have a `test/` produce two subprojects called `test` — one
            // id, two rows, and a click that selects both.
            let under_components = rel_path0.strip_prefix("components/");
            if idf_project && under_components.is_some_and(|name| name.contains('/')) {
                return None;
            }
            // A **component** of a component library or an application: a directory directly under
            // `components/`. For a library it is the product, and the one thing in the tree a user
            // adds, edits and removes; for an application it is the composition's own units. Either
            // way it says what it is rather than the generic "library", and it is named by its own
            // directory rather than by the wrapper it sits in (`components`).
            let is_component = idf_project && under_components.is_some();
            // A SpireApp root workspace is the project itself (its single
            // member crate is the app the root describes), so it stays as a
            // first-class subproject. Only the LEGACY multi-platform workspace
            // (core/rpi5/rock3c members) is an aggregate whose members are
            // expanded below instead.
            let is_spire_app = bs.structure == spire_core::build_types::ProjectStructure::SpireApp;
            if bs.is_workspace
                && !bs.workspace_members.is_empty()
                && rel_path0.is_empty()
                && !is_spire_app
            {
                return None;
            }
            // Use project_name or derive from project_path. For a nested
            // config (e.g. `components/sampler/CMakeLists.txt`) the enclosing
            // directory is the subproject's identity — not the config file
            // itself — so it matches what the user sees in the graph.
            //
            // The root config of a project that *is* its root — a SpireApp monorepo, or either
            // ESP-IDF type — is named after the project. The generic fallback below exists for the
            // opposite case: a root config sitting beside the real project (a bare Makefile next to
            // a Cargo workspace), where the build system is the only label there is. A library whose
            // only subproject is called "cmake" reads as a project with something else in it.
            let root_is_the_project = rel_path0.is_empty()
                && matches!(
                    bs.structure,
                    ProjectStructure::SpireApp
                        | ProjectStructure::IdfLibrary
                        | ProjectStructure::IdfApplication
                );
            let name = if is_component {
                // A component is called by its own directory: `components/sps30` is `sps30`, not
                // `components`.
                rel_path0
                    .rsplit('/')
                    .next()
                    .unwrap_or(rel_path0.as_str())
                    .to_string()
            } else if root_is_the_project {
                // The root subproject is the project: name it after it.
                if analysis.project_name.is_empty() {
                    build_system_label(&bs.build_system)
                } else {
                    analysis.project_name.clone()
                }
            } else {
                bs.project_name
                    .clone()
                    .or_else(|| {
                        bs.project_path.as_ref().and_then(|p| {
                            let p = p.trim_matches('/');
                            if p.is_empty() {
                                None
                            } else {
                                Some(
                                    p.split('/')
                                        .next()
                                        .map(str::to_string)
                                        .unwrap_or_else(|| p.to_string()),
                                )
                            }
                        })
                    })
                    .unwrap_or_else(|| {
                        // Root configs without a name (e.g. a bare Makefile
                        // wrapper next to a Cargo workspace) get a label from
                        // their build system instead of the opaque "unknown".
                        build_system_label(&bs.build_system)
                    })
            };
            let lang = match bs.build_system.as_str() {
                "Cargo" => "Rust",
                "SwiftPM" | "Xcode" => "Swift",
                "npm" | "pnpm" | "yarn" => "JavaScript",
                _ => "Other",
            };
            // project_path is already RELATIVE to the scan root — BuildManager
            // and the MCP fallback both normalize it in ProjectAnalyzerActor
            // (e.g. "toolkit", "rpi/hal"). Use it directly: the UI groups
            // subprojects by the first path component.
            let rel_path: String = bs
                .project_path
                .as_deref()
                .unwrap_or("")
                .trim_matches('/')
                .to_string();
            let is_root = rel_path.is_empty();
            let kind = if is_root {
                "project"
            } else if is_component {
                "component"
            } else {
                "library"
            };
            // **What the component is.** Read from the component's own `CMakeLists.txt`, where it is
            // stated, and read here rather than in Swift because it is a fact about the component and a
            // second reading could only disagree with the first. `null` for an entry that is not a
            // component, and for one that states nothing (written by hand) — the UI then shows no kind
            // at all, which is what it is.
            //
            // Beside it, **whose** component it is: a framework component is shipped with every
            // library and cannot be written or removed, which is a different thing from a generated
            // stub however alike the two look. The tool knows the three names (`FRAMEWORK_COMPONENTS`),
            // so the UI does not have to keep a second list that could drift from it.
            let (component_kind, component_framework, component_requires) = if is_component {
                let component = rel_path0.rsplit('/').next();
                let kind = component
                    .and_then(|name| {
                        crate::build::idf_projects::component_kind(
                            std::path::Path::new(&analysis.project_root),
                            name,
                        )
                    })
                    .map(|kind| kind.as_str());
                let framework = component
                    .filter(|name| crate::build::idf_projects::is_framework_component(name))
                    .map(|name| name.to_string());
                // **What the component requires**, from the same manifest: `idf_component_register(…
                // REQUIRES …)`. The build module's `CMakeLists.txt` read carries no dependency list,
                // so this is the one place a component's own requirements are read — for both groups
                // of rows, because a shipped component's requirements (and a vendored wrapper's) are
                // just as much a fact about the tree as a generated stub's.
                let requires = component
                    .map(|name| {
                        crate::build::idf_projects::component_requires(
                            std::path::Path::new(&analysis.project_root),
                            name,
                        )
                    })
                    .unwrap_or_default();
                (kind, framework, requires)
            } else {
                (None, None, Vec::new())
            };
            let files_json: Vec<serde_json::Value> = {
                let sp_path = bs.project_path.as_deref().unwrap_or("");
                let mut files = Vec::new();
                if sp_path.is_empty() {
                    collect_tree_files(&analysis.file_tree, &mut files);
                } else if let Some(dir_node) = find_tree_dir(&analysis.file_tree, sp_path) {
                    collect_tree_files(dir_node, &mut files);
                }
                files
            };
            let targets_json: Vec<serde_json::Value> = bs
                .targets
                .iter()
                .map(|t| {
                    serde_json::json!({
                        "name": t.name,
                        "kind": t.kind,
                        "platform": t.platform,
                        "sourceKind": t.source_kind,
                        "sourceUnits": t.source_units,
                        "dependencies": t.dependencies,
                    })
                })
                .collect();
            // A **component's** dependencies are the components its manifest requires; everything else
            // keeps the build module's own reading. IDF names a component rather than a released
            // version, so `version` is stated empty rather than invented.
            let dependencies_json: Vec<serde_json::Value> = if is_component {
                component_requires
                    .iter()
                    .map(|name| serde_json::json!({ "name": name, "version": "" }))
                    .collect()
            } else {
                bs.dependencies
                    .iter()
                    .map(|d| {
                        serde_json::json!({
                            "name": d.name.clone(),
                            "version": d.version_req.clone().unwrap_or_else(|| "".to_string())
                        })
                    })
                    .collect()
            };
            Some(serde_json::json!({
                "name": name,
                "kind": kind,
                "componentKind": component_kind,
                // Which framework component this is, when it is one — `null` for everything else.
                "componentFramework": component_framework,
                "buildSystem": bs.build_system,
                "description": bs.description.clone().unwrap_or_else(|| "".to_string()),
                "path": rel_path,
                "language": lang,
                "platformTargets": bs.platform_targets,
                "structure": bs.structure,
                "domains": bs.domains,
                "buildTargets": targets_json,
                "dependencies": dependencies_json,
                "files": files_json
            }))
        })
        .collect();

    // Cargo WORKSPACE members become first-class subprojects. The scanner's
    // workspace de-dup (`is_cargo_workspace_member`) reports only the ROOT
    // workspace Cargo.toml as a build system, so without this expansion the
    // multi-platform scaffold (core/ + rpi5/ + rock3c/) would collapse into a
    // single root subproject — and every member crate's Cargo.toml would only
    // appear via the directory fallback below (empty buildSystem, no files).
    // Emit one Cargo subproject per member (name = member dir, path = member
    // dir, files from the file tree). These entries also mark the member
    // directories as "covered", so the directory fallback skips them.
    let mut member_subprojects: Vec<serde_json::Value> = Vec::new();
    for bs in &analysis.build_systems {
        // SpireApp roots are emitted directly above (they are the project), so
        // never re-expand their members into duplicate subprojects.
        if !bs.is_workspace
            || bs.workspace_members.is_empty()
            || bs.structure == spire_core::build_types::ProjectStructure::SpireApp
        {
            continue;
        }
        for member in &bs.workspace_members {
            let member_path = member.path.trim_matches('/').to_string();
            let member_name = if !member.name.trim().is_empty() {
                member.name.clone()
            } else {
                member_path
                    .split('/')
                    .next_back()
                    .map(str::to_string)
                    .unwrap_or_else(|| member_path.clone())
            };
            let mut files = Vec::new();
            let mut build_targets = Vec::new();
            if let Some(dir_node) = find_tree_dir(&analysis.file_tree, &member_path) {
                collect_tree_files(dir_node, &mut files);
            }
            // Attach the member's own sub-build-system metadata when the
            // analyzer populated it (e.g. targets from the member Cargo.toml).
            for sub_bs in &analysis.build_systems {
                let sub_path = sub_bs
                    .project_path
                    .as_deref()
                    .unwrap_or("")
                    .trim_matches('/');
                if sub_path == member_path {
                    build_targets = sub_bs
                        .targets
                        .iter()
                        .map(|t| {
                            serde_json::json!({
                                "name": t.name,
                                "kind": t.kind,
                            })
                        })
                        .collect();
                    break;
                }
            }
            member_subprojects.push(serde_json::json!({
                "name": member_name,
                "kind": "library",
                "buildSystem": bs.build_system,
                "description": "",
                "path": member_path,
                "language": match bs.build_system.as_str() {
                    "Cargo" => "Rust",
                    _ => "Other",
                },
                "platformTargets": [],
                // The **workspace's** structure, inherited. A container's member crates are part of
                // the container, and a member that reported nothing here decoded as `native` — which
                // is how the container's growth actions came to appear only when the *workspace* was
                // selected and vanish the moment its crate was, since the UI gates them on this.
                "structure": bs.structure,
                "buildTargets": build_targets,
                "dependencies": bs.dependencies.iter().map(|d| serde_json::json!({
                    "name": d.name.clone(),
                    "version": d.version_req.clone().unwrap_or_else(|| "".to_string())
                })).collect::<Vec<_>>(),
                "files": files
            }));
        }
    }
    subprojects.extend(member_subprojects);

    // Collect full directory paths already covered by subprojects, so nested
    // build configs (e.g. `platforms/radxa/rock-3c/hal`) are each kept as
    // their own subproject instead of collapsing to the first path segment.
    let covered_dirs: Vec<String> = subprojects
        .iter()
        .filter_map(|sp| sp.get("path").and_then(|p| p.as_str()))
        .map(|p| p.trim_matches('/').to_string())
        .collect();

    // If no build-system subprojects were detected but the project has content
    // (files + languages), synthesize a first-class "main project" subproject so
    // the UI shows the root project (files/dependencies) instead of nothing.
    if subprojects.is_empty() {
        let total_files: usize = analysis.file_tree.total_file_count;
        if total_files > 0 || !analysis.languages.is_empty() {
            let main_lang = analysis
                .languages
                .first()
                .map(|l| l.language.clone())
                .unwrap_or_else(|| "Unknown".to_string());
            subprojects.push(serde_json::json!({
                "name": analysis.project_name,
                "kind": "project",
                "buildSystem": "",
                "description": "Main project (no build config detected)",
                "path": "",
                "language": main_lang
            }));
        }
    }

    // Add top-level directories from the file tree that aren't themselves
    // build-config subprojects. Match by full path (already deduped above) so
    // intermediate directories are only listed once. If a build system was
    // found at the project root (path ""), the root project already covers
    // every top-level directory — so don't add spurious "directory" entries
    // that collide with real subprojects.
    let root_has_subproject = covered_dirs.iter().any(|p| p.is_empty());
    if !root_has_subproject {
        for dir in &analysis.file_tree.directories {
            let ancestor_covered = covered_dirs
                .iter()
                .any(|p| !p.is_empty() && p.starts_with(&dir.path));
            if !ancestor_covered
                && !covered_dirs.contains(&dir.path)
                && !covered_dirs.contains(&dir.name)
            {
                subprojects.push(serde_json::json!({
                    "name": dir.name,
                    "kind": "directory",
                    "buildSystem": "",
                    "path": dir.path,
                    "language": dir.role
                }));
            }
        }
    }
    // DIAGNOSTIC: log the FULL serialized subprojects array exactly as Swift
    // will decode it, plus per-subproject detail — so "no subprojects" is
    // localized to decode-vs-render from real bytes, not guesses.
    {
        // Gate the full-JSON dump behind debug: it can exceed 50 KB for large
        // projects (domains + per-target deps), and formatting/writing it sits
        // in the project-open path. Debug traces retain the diagnostic value.
        if tracing::enabled!(tracing::Level::DEBUG) {
            let json = serde_json::to_string(&subprojects).unwrap_or_default();
            tracing::debug!(
                "serialize_analysis: project_root={} subprojects_json(compact)={}",
                analysis.project_root,
                json
            );
        }
        // INFO, not debug: `structure` is the key the UI gates per-structure action
        // surfaces on (the container's board/driver actions, say), and the app's
        // tracing filter defaults to `info` (see `init_tracing`) — so a
        // debug-only line could never be seen where the gate actually matters.
        // The file LIST is deliberately not logged (it reaches ~50 KB for large
        // projects); only its count is.
        for sp in &subprojects {
            let name = sp.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let path = sp.get("path").and_then(|v| v.as_str()).unwrap_or("");
            let kind = sp.get("kind").and_then(|v| v.as_str()).unwrap_or("");
            let structure = sp
                .get("structure")
                .and_then(|v| v.as_str())
                .unwrap_or("<none>");
            let file_count = sp
                .get("files")
                .and_then(|v| v.as_array())
                .map(|arr| arr.len())
                .unwrap_or(0);
            tracing::info!(
                "serialize_analysis: subproject name={} path={} kind={} structure={} files={}",
                name,
                path,
                kind,
                structure,
                file_count
            );
        }
    }
    // Serialize file tree as a JSON value
    let file_tree_json = serde_json::to_value(&analysis.file_tree).unwrap_or(serde_json::json!({}));

    serde_json::json!({
        "name": analysis.project_name,
        "root": analysis.project_root,
        "languages": languages_json,
        "buildSystems": build_systems,
        "architecture": analysis.architecture_summary,
        "subprojects": subprojects,
        "fileTree": file_tree_json
    })
}

/// Parse a JSON-RPC request and dispatch it to the single CoordinatorActor
/// router. All method routing lives in `coordinator.rs` (including the app-only
/// `project/open`, `createProject/*`, `rag/*`, … handlers, which use the
/// dispatch deps attached via `CoordinatorMessage::SetFfiDeps`). This wrapper
/// only parses, instruments, and forwards — it never branches on the method.
fn process_json_request(request_json: &str) -> String {
    let Some(state) = STATE.get() else {
        return r#"{"error":"Not initialized"}"#.to_string();
    };

    let parsed: serde_json::Value = match serde_json::from_str(request_json) {
        Ok(v) => v,
        Err(e) => return format!(r#"{{"error":"JSON: {}"}}"#, e),
    };
    let method = match parsed.get("method").and_then(|v| v.as_str()) {
        Some(m) => m.to_string(),
        None => return r#"{"error":"Missing method"}"#.to_string(),
    };
    // Fast-path RPC instrumentation: logs every request's method/tool at entry
    // so a long gap between "enter" and the next log localizes exactly which
    // request is hanging (e.g. the 2-minute "Opening project…"). The RAII guard
    // logs the elapsed time when this function returns via ANY path.
    let req_tool = parsed
        .get("params")
        .and_then(|p| p.get("tool"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    struct RpcGuard {
        name: String,
        tool: String,
        start: std::time::Instant,
    }
    impl Drop for RpcGuard {
        fn drop(&mut self) {
            tracing::info!(
                "[RPC] exit method={} tool={} elapsed_ms={}",
                self.name,
                self.tool,
                self.start.elapsed().as_millis()
            );
        }
    }
    tracing::info!(
        "[RPC] enter method={} tool={} len={}",
        method,
        req_tool,
        request_json.len()
    );
    let _rpc_guard = RpcGuard {
        name: method.clone(),
        tool: req_tool.to_string(),
        start: std::time::Instant::now(),
    };

    let params = parsed
        .get("params")
        .cloned()
        .unwrap_or(serde_json::Value::Null);

    // Clone the sender + a runtime handle from the immutable, lock-free state,
    // then block on the coordinator RPC. No lock is held across `block_on`, so
    // the build-event waiter can drain while a build is streaming.
    let (coord_tx, runtime_handle) = (state.coordinator_tx.clone(), state.runtime.handle().clone());

    let result: Result<String, String> = runtime_handle.block_on(async {
        let (t, r) = tokio::sync::oneshot::channel();
        coord_tx
            .send(CoordinatorMessage::HandleRequest {
                method,
                params,
                response_tx: t,
            })
            .await
            .map_err(|e| format!("Coord: {}", e))?;
        r.await
            .map_err(|e| format!("Resp: {}", e))
            .map(|v| serde_json::to_string(&v).unwrap_or_default())
    });
    match result {
        Ok(s) => s,
        Err(e) => format!(r#"{{"error":"{}"}}"#, e),
    }
}

/// Send a JSON-RPC request to the Spire core and return the JSON reply.
///
/// # Safety
///
/// `request_ptr` must be a non-null pointer to a NUL-terminated UTF-8 C string
/// that stays valid for the duration of the call. The returned pointer is a
/// Rust-allocated C string that the caller must release with
/// [`spire_free_string`].
#[no_mangle]
pub unsafe extern "C" fn spire_send_json(
    request_ptr: *const std::ffi::c_char,
) -> *mut std::ffi::c_char {
    use std::panic;
    let result = panic::catch_unwind(|| {
        init_actor_system();
        let request = match unsafe { CStr::from_ptr(request_ptr) }.to_str() {
            Ok(s) => s.to_string(),
            Err(e) => {
                return CString::new(format!(r#"{{"error":"UTF-8: {}"}}"#, e))
                    .unwrap()
                    .into_raw()
            }
        };
        let response = process_json_request(&request);
        CString::new(response).unwrap().into_raw()
    });
    match result {
        Ok(ptr) => ptr,
        Err(info) => {
            let msg = info
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| info.downcast_ref::<String>().cloned())
                .unwrap_or("unknown".into());
            CString::new(format!(r#"{{"error":"Panic: {}"}}"#, msg))
                .unwrap()
                .into_raw()
        }
    }
}

/// Block until a file-watcher event arrives or `timeout_ms` elapses.
///
/// # Safety
///
/// Takes no pointers; `unsafe` only as a C ABI entry point. The returned pointer
/// is a Rust-allocated C string that the caller must release with
/// [`spire_free_string`], or null when the timeout expires.
#[no_mangle]
pub unsafe extern "C" fn spire_wait_for_event(timeout_ms: u32) -> *mut std::ffi::c_char {
    init_actor_system();
    let timeout = std::time::Duration::from_millis(timeout_ms as u64);

    // Ask the actor that owns the broadcast receiver for the next event. The
    // receiver is a cursor, so it lives in the actor; here we touch only its
    // sender via an immutable, lock-free read of `STATE`.
    let Some(state) = STATE.get() else {
        return std::ptr::null_mut();
    };
    let (event_stream_tx, runtime_handle) =
        (state.event_stream.clone(), state.runtime.handle().clone());

    let payload = runtime_handle.block_on(async move {
        let (reply_to, reply) = tokio::sync::oneshot::channel();
        if event_stream_tx
            .send(EventStreamMessage::Next { timeout, reply_to })
            .await
            .is_err()
        {
            return None;
        }
        reply.await.ok().flatten()
    });

    match payload {
        Some(m) => CString::new(m).unwrap().into_raw(),
        None => std::ptr::null_mut(),
    }
}

/// Drain the accumulated build events without blocking.
///
/// # Safety
///
/// Takes no pointers; `unsafe` only as a C ABI entry point. The returned pointer
/// is a Rust-allocated C string that the caller must release with
/// [`spire_free_string`], or null when nothing is buffered.
#[no_mangle]
pub unsafe extern "C" fn spire_drain_build_events() -> *mut std::ffi::c_char {
    init_actor_system();
    // Drain the actor-owned build-event log: clone the sender + a runtime
    // handle from the immutable state, then block (no lock is held).
    let Some(state) = STATE.get() else {
        return std::ptr::null_mut();
    };
    let payload = {
        let (event_log_tx, runtime) = (
            state.build_event_log.clone(),
            state.runtime.handle().clone(),
        );
        runtime.block_on(async move {
            let (t, r) = tokio::sync::oneshot::channel();
            if event_log_tx
                .send(BuildEventLogMessage::Drain { reply_to: t })
                .await
                .is_err()
            {
                return String::new();
            }
            let drained = r.await.unwrap_or_default();
            if drained.is_empty() {
                String::new()
            } else {
                serde_json::json!(drained).to_string()
            }
        })
    };
    if payload.is_empty() {
        std::ptr::null_mut()
    } else {
        CString::new(payload).unwrap().into_raw()
    }
}

/// Wait for a build event (blocking until the log actor notifies or timeout).
/// Returns a JSON array of drained events, or null on timeout. Async push — no
/// polling/timer on the Swift side. The buffer itself lives in the
/// BuildEventLogActor; the FFI holds only its sender + a Notify.
///
/// # Safety
///
/// Takes no pointers; `unsafe` only as a C ABI entry point. The returned pointer
/// is a Rust-allocated C string that the caller must release with
/// [`spire_free_string`], or null when the timeout expires.
#[no_mangle]
pub unsafe extern "C" fn spire_wait_for_build_event(timeout_ms: u32) -> *mut std::ffi::c_char {
    init_actor_system();
    let timeout = std::time::Duration::from_millis(timeout_ms as u64);

    // Clone the sender, notify, and a runtime handle from the immutable state,
    // then block (no lock is held across the wait).
    let Some(state) = STATE.get() else {
        return std::ptr::null_mut();
    };
    let (event_log_tx, notify, runtime) = (
        state.build_event_log.clone(),
        state.build_notify.clone(),
        state.runtime.handle().clone(),
    );

    // Drain-first-then-wait loop: check the log BEFORE waiting so a wakeup is
    // never missed (Notify coalesces bursts into one permit; anything that
    // arrived while we were not waiting is caught on the next iteration).
    let payload = runtime.block_on(async move {
        loop {
            // 1. Drain any events already logged.
            let (t, r) = tokio::sync::oneshot::channel();
            if event_log_tx
                .send(BuildEventLogMessage::Drain { reply_to: t })
                .await
                .is_err()
            {
                return String::new();
            }
            let drained = r.await.unwrap_or_default();
            if !drained.is_empty() {
                tracing::info!(
                    "spire_wait_for_build_event: drained {} events",
                    drained.len()
                );
                return serde_json::json!(drained).to_string();
            }
            // 2. Nothing buffered — wait for the log actor's notification.
            tokio::select! {
                _ = notify.notified() => {
                    // Woken; loop drains whatever accumulated.
                }
                _ = tokio::time::sleep(timeout) => {
                    tracing::info!("spire_wait_for_build_event: timeout after {}ms", timeout_ms);
                    return String::new();
                }
            }
        }
    });

    if payload.is_empty() {
        std::ptr::null_mut()
    } else {
        CString::new(payload).unwrap().into_raw()
    }
}
/// The core's resolved per-application config directory, e.g. `~/.spire/spire-esp32`.
///
/// For the host to place its own files beside the core's — the recent-projects
/// list and the scaffold log — so both sides agree on the scope rather than each
/// re-deriving it. Does **not** initialise the actor system; it does adopt a
/// pre-scope `~/.spire/*` layout first (idempotently), because the host asks
/// this before its first call and expects the answer to already hold its files.
///
/// # Safety
///
/// Takes no pointers; `unsafe` only as a C ABI entry point. The returned pointer
/// is a Rust-allocated C string that the caller must release with
/// [`spire_free_string`].
#[no_mangle]
pub unsafe extern "C" fn spire_config_dir() -> *mut std::ffi::c_char {
    // Name the application here too: this may be the host's very first call,
    // before `init_actor_system` has run.
    spire_core::config::set_app_name(env!("CARGO_PKG_NAME"));
    // Adopt a pre-scope `~/.spire/*` layout before answering, so the directory
    // handed back already holds the adopted files. Idempotent.
    spire_core::config::migrate_legacy_layout();
    let dir = spire_core::config::config_dir();
    CString::new(dir.to_string_lossy().as_bytes())
        .map(CString::into_raw)
        .unwrap_or(std::ptr::null_mut())
}

/// The core's resolved **component library** root: the vendored `idf/` project.
///
/// The host opens it as a project (the icon bar's "Component Library"), and the
/// installer writes it into the `spire-idf` manifest, so both sides have to ask
/// the same question rather than each deriving the path. See
/// [`crate::library::library_root`] for the resolution order (`SPIRE_LIBRARY_ROOT`,
/// then the crate source-relative `idf/`).
///
/// Does **not** initialise the actor system; the answer is a property of the
/// binary, not of any store.
///
/// # Safety
///
/// Takes no pointers; `unsafe` only as a C ABI entry point. The returned pointer
/// is a Rust-allocated C string that the caller must release with
/// [`spire_free_string`].
#[no_mangle]
pub unsafe extern "C" fn spire_library_root() -> *mut std::ffi::c_char {
    let dir = crate::library::library_root();
    CString::new(dir.to_string_lossy().as_bytes())
        .map(CString::into_raw)
        .unwrap_or(std::ptr::null_mut())
}

/// Whether `path` is a file this process may **exec** — the executable bit, not merely existence.
///
/// `execve` refuses the difference and writes nothing when it refuses, which is why this is
/// checked rather than assumed: see [`monitor_command`].
#[cfg(unix)]
fn is_executable(path: &std::path::Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable(path: &std::path::Path) -> bool {
    path.is_file()
}

/// One serial-console launch: what to `execve`, with what arguments, and the environment additions
/// that make it run.
struct MonitorCommand {
    /// **Always a path that exists** — see [`monitor_command`].
    program: String,
    args: Vec<String>,
    env: Vec<(String, String)>,
}

/// The monitor launch for `install` — the pure half, so all three answers are testable against a
/// temporary install tree.
///
/// The program is absolute and checked, and that is not tidiness. The host starts the PTY child
/// with `execve(2)` (SwiftTerm's `Pty.swift`), which searches no `PATH` and, when the exec fails,
/// calls `_exit(127)` **without writing a byte**. So a `program` of `"idf.py"` is not a command that
/// might not be found — it is a window that opens empty and never says why.
///
/// Three answers, in order:
///
/// 1. `<venv>/bin/python <IDF_PATH>/tools/idf.py` — the venv's interpreter is the one `idf.py`'s
///    `#!/usr/bin/env python` shebang would pick, named rather than resolved;
/// 2. `<IDF_PATH>/tools/idf.py` alone, when there is no venv: it is an executable script, and the
///    `PATH` in `env` is what its shebang resolves `python` against;
/// 3. `/bin/zsh -l -c 'exec idf.py monitor'` when there is no install, or no executable `idf.py` in
///    it — a shell searches `PATH`, reads the person's profile, and **says** what went wrong,
///    which is the one thing an empty terminal cannot do.
fn monitor_command(install: Option<&crate::build::idf_env::IdfInstall>) -> MonitorCommand {
    let Some(install) = install else {
        return shell_monitor_command(Vec::new());
    };
    let env = install.env();
    let idf_py = install.idf_py();
    if !is_executable(&idf_py) {
        // An install whose `tools/idf.py` cannot be exec'd cannot be named directly. The shell can,
        // and the install's environment still goes with it — `IDF_PATH` is worth having.
        return shell_monitor_command(env);
    }
    let idf_py = idf_py.to_string_lossy().to_string();
    match install.python().filter(|python| is_executable(python)) {
        Some(python) => MonitorCommand {
            program: python.to_string_lossy().to_string(),
            args: vec![idf_py, "monitor".to_string()],
            env,
        },
        None => MonitorCommand {
            program: idf_py,
            args: vec!["monitor".to_string()],
            env,
        },
    }
}

/// The last answer: a login shell, so `PATH` is searched — and a failure is a line in the terminal
/// instead of an empty window.
fn shell_monitor_command(env: Vec<(String, String)>) -> MonitorCommand {
    MonitorCommand {
        // `/bin/zsh` is what the host's other terminal launches, and it exists on every macOS this
        // app runs on. `-l` so the person's profile is read; `exec` so Ctrl+] reaches the monitor
        // rather than a shell waiting on it.
        program: "/bin/zsh".to_string(),
        args: vec![
            "-l".to_string(),
            "-c".to_string(),
            "exec idf.py monitor".to_string(),
        ],
        env,
    }
}

/// The command a host should run to **monitor** a board over serial: `idf.py monitor`, in the
/// project root, with the ESP-IDF environment the *flash* uses.
///
/// The host's Monitor window is the app's own terminal (`LocalProcessTerminalView`), so it needs
/// three things and nothing else: a program, its arguments, and the environment. Asking the core
/// for all three is what keeps the monitor and `build_flash` on **one** resolution of ESP-IDF.
///
/// That resolution is [`crate::build::idf_env::resolve_idf_install`], **not**
/// `install_for_build`: the latter answers *is there anything to add to this process's
/// environment* and returns `None` for a process a shell already exported one into — which is how
/// the host is normally started. `None` there means "nothing to add", not "no install", and reading
/// it as the latter is what handed the PTY a bare `idf.py` and an empty window. The two agree on
/// *which* install in every case, because the export check is made against the resolved install.
///
/// Answers JSON:
///
/// ```json
/// {"program": ".../python", "args": [".../tools/idf.py", "monitor"], "env": [["IDF_PATH", "…"]], "cwd": "…"}
/// ```
///
/// `program` is always something the PTY can `execve` — an absolute interpreter or script, else
/// `/bin/zsh` (see [`monitor_command`]) — so no answer is a launch that fails silently.
/// `project_path` is the application root (`idf.py monitor` reads `sdkconfig`/`build/` from the
/// working directory); a null pointer answers an empty `cwd`, which the caller treats as "use the
/// project it has".
///
/// # Safety
///
/// `project_path` must be null or a NUL-terminated C string. The returned pointer is a
/// Rust-allocated C string the caller must release with [`spire_free_string`].
#[no_mangle]
pub unsafe extern "C" fn spire_idf_monitor_command(
    project_path: *const std::ffi::c_char,
) -> *mut std::ffi::c_char {
    let cwd = if project_path.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(project_path) }
            .to_string_lossy()
            .to_string()
    };
    // `idf.py monitor` takes no build-only option: the port is auto-detected exactly as `flash`
    // auto-detects it, and the baud comes from the project's `sdkconfig`.
    let install = crate::build::idf_env::resolve_idf_install();
    let command = monitor_command(install.as_ref());
    let payload = serde_json::json!({
        "program": command.program,
        "args": command.args,
        "env": command.env,
        "cwd": cwd,
    });
    CString::new(payload.to_string())
        .map(CString::into_raw)
        .unwrap_or(std::ptr::null_mut())
}

/// Free a C string previously returned by one of the `spire_*` entry points.
///
/// # Safety
///
/// `ptr` must be either null or a pointer previously returned by
/// `spire_send_json` / `spire_wait_for_event` / `spire_drain_build_events` /
/// `spire_wait_for_build_event` / `spire_config_dir` / `spire_library_root` /
/// `spire_idf_monitor_command` and not yet freed. Passing any other pointer, or
/// freeing the same pointer twice, is undefined behaviour.
#[no_mangle]
pub unsafe extern "C" fn spire_free_string(ptr: *mut std::ffi::c_char) {
    if !ptr.is_null() {
        unsafe {
            let _ = CString::from_raw(ptr);
        }
    }
}

#[cfg(test)]
mod serialize_analysis_tests {
    use super::serialize_analysis;
    use crate::subsystems::project::project_analyzer::{
        LanguageBreakdown, ProjectAnalysis, RoleBreakdown,
    };
    use spire_core::analyzer::models::DirectoryNode;
    use spire_core::build_types::{
        BuildMetadata, DomainEditability, ProjectDomain, ProjectStructure, WorkspaceMember,
    };

    fn meta(
        build_system: &str,
        name: Option<&str>,
        path: &str,
        is_workspace: bool,
        members: Vec<WorkspaceMember>,
        structure: ProjectStructure,
    ) -> BuildMetadata {
        BuildMetadata {
            project_name: name.map(str::to_string),
            build_system: build_system.to_string(),
            project_path: Some(path.to_string()),
            is_workspace,
            workspace_members: members,
            structure,
            ..Default::default()
        }
    }

    fn domain(id: &str) -> ProjectDomain {
        ProjectDomain {
            id: id.to_string(),
            name: id.to_string(),
            kind: "common".to_string(),
            files: Vec::new(),
            dependencies: Vec::new(),
            build_spec: None,
            editability: DomainEditability::Fillable,
            contracts: Vec::new(),
        }
    }

    fn spire_gis_analysis() -> ProjectAnalysis {
        let mut cargo = meta(
            "Cargo",
            None,
            "",
            true,
            vec![WorkspaceMember {
                name: "spire-gis".to_string(),
                path: "crates/spire-gis".to_string(),
                version: None,
            }],
            ProjectStructure::SpireApp,
        );
        cargo.domains = vec![domain("core"), domain("ui")];
        ProjectAnalysis {
            project_root: "/tmp/spire-gis".to_string(),
            project_name: "spire-gis".to_string(),
            file_tree: DirectoryNode::default(),
            build_systems: vec![
                cargo,
                meta("Make", None, "", false, vec![], ProjectStructure::Native),
                meta(
                    "SwiftPM",
                    Some("swift"),
                    "ui/swift",
                    false,
                    vec![],
                    ProjectStructure::Native,
                ),
            ],
            languages: vec![LanguageBreakdown {
                language: "Rust".to_string(),
                file_count: 1,
                line_estimate: 1,
            }],
            directory_roles: vec![],
            file_roles: vec![RoleBreakdown {
                role: "entry".to_string(),
                count: 1,
            }],
            entry_points: vec![],
            architecture_summary: String::new(),
            total_files: 1,
            total_dirs: 0,
            total_lines: 1,
        }
    }

    /// The SpireApp root is the project itself: it must appear as ONE Cargo
    /// subproject (named after the project, with its structure + domains),
    /// alongside the Swift and Make subprojects — never dropped, never
    /// duplicated by the workspace-member expansion.
    #[test]
    fn spire_app_root_is_one_cargo_subproject_not_unknown() {
        let json = serialize_analysis(&spire_gis_analysis());
        let sp = json
            .get("subprojects")
            .and_then(serde_json::Value::as_array)
            .unwrap();
        let labels: Vec<String> = sp
            .iter()
            .map(|s| {
                format!(
                    "{}[{}]",
                    s.get("name").and_then(|v| v.as_str()).unwrap_or("?"),
                    s.get("buildSystem").and_then(|v| v.as_str()).unwrap_or("")
                )
            })
            .collect();
        eprintln!("subprojects = {labels:?}");

        assert_eq!(sp.len(), 3, "expected 3 subprojects: {labels:?}");

        // The Cargo subproject is the project root, named after the project,
        // carrying the SpireApp structure + core/ui domains.
        let cargo = sp
            .iter()
            .find(|s| s.get("buildSystem").and_then(|v| v.as_str()) == Some("Cargo"))
            .expect("Cargo subproject present");
        assert_eq!(
            cargo.get("name").and_then(|v| v.as_str()),
            Some("spire-gis")
        );
        assert_eq!(
            cargo.get("structure").and_then(|v| v.as_str()),
            Some("spire_app")
        );
        let domains = cargo.get("domains").and_then(|v| v.as_array()).unwrap();
        let domain_ids: Vec<&str> = domains
            .iter()
            .filter_map(|d| d.get("id").and_then(|v| v.as_str()))
            .collect();
        assert!(domain_ids.contains(&"core"));
        assert!(domain_ids.contains(&"ui"));

        // Swift and Make subprojects, neither labelled "unknown".
        let names: Vec<&str> = sp
            .iter()
            .filter_map(|s| s.get("name").and_then(|v| v.as_str()))
            .collect();
        assert!(names.contains(&"swift"), "swift missing: {names:?}");
        assert!(names.contains(&"make"), "make missing: {names:?}");
        assert!(!names.contains(&"unknown"), "no unknown label: {names:?}");
    }

    /// A legacy multi-platform Cargo workspace (platform member crates) must
    /// still expand its members and NOT emit the root — unchanged behaviour.
    #[test]
    fn legacy_cargo_workspace_expands_members() {
        let analysis = ProjectAnalysis {
            project_name: "embedded".to_string(),
            build_systems: vec![meta(
                "Cargo",
                None,
                "",
                true,
                vec![
                    WorkspaceMember {
                        name: "core".to_string(),
                        path: "core".to_string(),
                        version: None,
                    },
                    WorkspaceMember {
                        name: "rpi5".to_string(),
                        path: "rpi5".to_string(),
                        version: None,
                    },
                ],
                ProjectStructure::Native,
            )],
            ..spire_gis_analysis()
        };
        let json = serialize_analysis(&analysis);
        let sp = json
            .get("subprojects")
            .and_then(serde_json::Value::as_array)
            .unwrap();
        let names: Vec<&str> = sp
            .iter()
            .filter_map(|s| s.get("name").and_then(|v| v.as_str()))
            .collect();
        assert!(names.contains(&"core"), "member core missing: {names:?}");
        assert!(names.contains(&"rpi5"), "member rpi5 missing: {names:?}");
    }

    /// **A container's member crates inherit the workspace's structure.**
    ///
    /// They reported nothing here once, so they decoded as `native` — and the UI, which gates a
    /// container's board/driver actions on this value, showed them for the *workspace* and hid them
    /// the moment its crate was selected, which is the natural thing to click. Reported by hand as
    /// "the actions are inconsistent".
    ///
    /// Inherited rather than re-derived: the member crates of a container are part of it, and that is
    /// the fact an action surface has to key on.
    #[test]
    fn container_members_inherit_the_workspace_structure() {
        let analysis = ProjectAnalysis {
            project_name: "weather-embedded".to_string(),
            build_systems: vec![meta(
                "Cargo",
                Some("weather-embedded"),
                "",
                true,
                vec![WorkspaceMember {
                    name: "weather-embedded".to_string(),
                    path: "crates/weather-embedded".to_string(),
                    version: None,
                }],
                ProjectStructure::Embedded,
            )],
            ..spire_gis_analysis()
        };

        let json = serialize_analysis(&analysis);
        let sp = json
            .get("subprojects")
            .and_then(serde_json::Value::as_array)
            .unwrap();
        let member = sp
            .iter()
            .find(|s| s.get("path").and_then(|v| v.as_str()) == Some("crates/weather-embedded"))
            .unwrap_or_else(|| panic!("the member crate is a subproject: {sp:?}"));
        assert_eq!(
            member.get("structure").and_then(|v| v.as_str()),
            Some("embedded"),
            "a container's crate carries the container's structure: {member}"
        );
    }

    /// A component library's `main/` is the build harness, and it is not a subproject.
    ///
    /// Pinned because the harness exists only so `idf.py build` has something to compile, and
    /// listing it makes a fresh library look like it already contains an application — the one thing
    /// the library type is for.
    #[test]
    fn a_librarys_build_harness_is_not_a_subproject() {
        let analysis = ProjectAnalysis {
            project_root: "/tmp/spire-idf".to_string(),
            project_name: "spire-idf".to_string(),
            build_systems: vec![
                meta(
                    "CMake",
                    None,
                    "",
                    false,
                    vec![],
                    ProjectStructure::IdfLibrary,
                ),
                // The harness, analysed like any other `CMakeLists.txt` under the root — which is
                // how it ends up in the list at all.
                meta(
                    "CMake",
                    Some("main"),
                    "main",
                    false,
                    vec![],
                    ProjectStructure::Native,
                ),
            ],
            ..spire_gis_analysis()
        };

        let json = serialize_analysis(&analysis);
        let paths = subproject_paths(&json);
        assert!(
            !paths.contains(&"main".to_string()),
            "the harness is not a subproject: {paths:?}"
        );
        assert!(
            paths.contains(&String::new()),
            "the project itself still is: {paths:?}"
        );
        // …and it is called by its name, not by the name of its build system.
        let root_name = json
            .get("subprojects")
            .and_then(serde_json::Value::as_array)
            .and_then(|sp| {
                sp.iter()
                    .find(|s| s.get("path").and_then(|v| v.as_str()) == Some(""))
                    .and_then(|s| s.get("name"))
                    .and_then(|v| v.as_str())
                    .map(str::to_string)
            });
        assert_eq!(root_name.as_deref(), Some("spire-idf"), "{json}");
    }

    /// A **component's kind** — and whether it is one of the shipped **framework** components — reaches
    /// the UI on the keys the UI reads.
    ///
    /// `componentKind` and `componentFramework` are joins between two languages: `serialize_analysis`
    /// writes them here and `SubprojectInfo` reads those exact spellings there, where a miss decodes as
    /// `nil` — and `nil` is a *meaningful* value on the Swift side ("this component states no kind";
    /// "this component is the library's own work"). So a drift would present as a component spire-esp32
    /// itself created being shown as one written by hand, or as the framework being offered a Write
    /// button it cannot honour, rather than as an error anywhere.
    ///
    /// The pair is the point of the test: `actors` and `moving_average` state the **same kind**
    /// (`library`), so the kind alone cannot tell a shipped framework component from a generated stub —
    /// which is exactly the mistake this key exists to prevent. The kind is read from the component's
    /// own `CMakeLists.txt`, so this test writes those files the way the emitter writes them.
    #[test]
    fn a_components_kind_travels_on_the_key_the_ui_reads() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for (name, kind) in [
            ("sps30", "driver"),
            ("moving_average", "library"),
            // Deliberately the same kind as `moving_average`: a framework component is a library, and
            // only `componentFramework` says which of the two it is.
            ("actors", "library"),
        ] {
            let component = root.join("components").join(name);
            std::fs::create_dir_all(&component).unwrap();
            std::fs::write(
                component.join("CMakeLists.txt"),
                format!(
                    "set(SPIRE_COMPONENT_KIND {kind})\n\
                     idf_component_register(SRCS \"src/{name}.cpp\" INCLUDE_DIRS \"include\")\n"
                ),
            )
            .unwrap();
        }
        // …and one that states no kind, which is what a hand-written component looks like.
        let handwritten = root.join("components/handwritten");
        std::fs::create_dir_all(&handwritten).unwrap();
        std::fs::write(
            handwritten.join("CMakeLists.txt"),
            "idf_component_register(SRCS \"src/x.cpp\" INCLUDE_DIRS \"include\")\n",
        )
        .unwrap();
        let analysis = ProjectAnalysis {
            project_root: root.display().to_string(),
            project_name: "sensors".to_string(),
            build_systems: vec![
                meta(
                    "CMake",
                    None,
                    "",
                    false,
                    vec![],
                    ProjectStructure::IdfLibrary,
                ),
                meta(
                    "CMake",
                    Some("sps30"),
                    "components/sps30",
                    false,
                    vec![],
                    ProjectStructure::Native,
                ),
                meta(
                    "CMake",
                    Some("moving_average"),
                    "components/moving_average",
                    false,
                    vec![],
                    ProjectStructure::Native,
                ),
                meta(
                    "CMake",
                    Some("handwritten"),
                    "components/handwritten",
                    false,
                    vec![],
                    ProjectStructure::Native,
                ),
                meta(
                    "CMake",
                    Some("actors"),
                    "components/actors",
                    false,
                    vec![],
                    ProjectStructure::Native,
                ),
            ],
            ..spire_gis_analysis()
        };

        let json = serialize_analysis(&analysis);
        let sp = json
            .get("subprojects")
            .and_then(serde_json::Value::as_array)
            .unwrap();
        let key_of = |path: &str, key: &str| {
            sp.iter()
                .find(|s| s.get("path").and_then(|v| v.as_str()) == Some(path))
                .and_then(|s| s.get(key))
                .cloned()
        };
        let kind_of = |path: &str| key_of(path, "componentKind");
        let framework_of = |path: &str| key_of(path, "componentFramework");

        assert_eq!(
            kind_of("components/sps30"),
            Some(serde_json::json!("driver")),
            "{json}"
        );
        assert_eq!(
            kind_of("components/moving_average"),
            Some(serde_json::json!("library")),
            "{json}"
        );
        // A component that states nothing is `null`, not a default: the sheet shows no kind at all.
        assert_eq!(
            kind_of("components/handwritten"),
            Some(serde_json::Value::Null),
            "{json}"
        );
        // The key is always present — `null` for an entry that is not a component and for one that
        // states nothing — so the Swift side has one structure to decode rather than two absences.
        assert_eq!(kind_of(""), Some(serde_json::Value::Null), "{json}");

        // **And whose component it is.** `actors` is a framework component; the others are the
        // library's own work. The two halves matter equally: a false positive would lock a component
        // the user added out of its own Write button.
        assert_eq!(
            framework_of("components/actors"),
            Some(serde_json::json!("actors")),
            "{json}"
        );
        assert_eq!(
            kind_of("components/actors"),
            Some(serde_json::json!("library")),
            "a framework component is still a library — which is why the kind alone cannot say this"
        );
        for path in [
            "components/sps30",
            "components/moving_average",
            "components/handwritten",
        ] {
            assert_eq!(
                framework_of(path),
                Some(serde_json::Value::Null),
                "{path} is the library's own work, not the framework: {json}"
            );
        }
        assert_eq!(framework_of(""), Some(serde_json::Value::Null), "{json}");
    }
    /// **What a component requires** reaches the UI on `dependencies`, the key its `Dependencies` card
    /// reads — taken from the manifest's own `REQUIRES`/`PRIV_REQUIRES`, which the build module's
    /// `CMakeLists.txt` analysis does not carry.
    ///
    /// A component the tree merely **holds** is why it matters: a shipped `actors` and a vendored
    /// `lvgl` have no Write button, so "what it is built on" is most of what their pane can honestly
    /// say. A missing key would draw an empty list, which reads as "requires nothing".
    #[test]
    fn a_components_requirements_travel_on_the_dependency_key() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for (name, register) in [
            (
                "sps30",
                "idf_component_register(SRCS \"src/sps30.cpp\" INCLUDE_DIRS \"include\" \
                 REQUIRES esp_driver_i2c PRIV_REQUIRES log)\n",
            ),
            (
                "standalone",
                "idf_component_register(SRCS \"src/x.cpp\" INCLUDE_DIRS \"include\")\n",
            ),
        ] {
            let component = root.join("components").join(name);
            std::fs::create_dir_all(&component).unwrap();
            std::fs::write(
                component.join("CMakeLists.txt"),
                format!("set(SPIRE_COMPONENT_KIND library)\n{register}"),
            )
            .unwrap();
        }
        let analysis = ProjectAnalysis {
            project_root: root.display().to_string(),
            project_name: "sensors".to_string(),
            build_systems: vec![
                meta(
                    "CMake",
                    None,
                    "",
                    false,
                    vec![],
                    ProjectStructure::IdfLibrary,
                ),
                meta(
                    "CMake",
                    Some("sps30"),
                    "components/sps30",
                    false,
                    vec![],
                    ProjectStructure::Native,
                ),
                meta(
                    "CMake",
                    Some("standalone"),
                    "components/standalone",
                    false,
                    vec![],
                    ProjectStructure::Native,
                ),
            ],
            ..spire_gis_analysis()
        };

        let json = serialize_analysis(&analysis);
        let sp = json
            .get("subprojects")
            .and_then(serde_json::Value::as_array)
            .unwrap();
        let dependencies_of = |path: &str| {
            sp.iter()
                .find(|s| s.get("path").and_then(|v| v.as_str()) == Some(path))
                .and_then(|s| s.get("dependencies"))
                .cloned()
        };

        assert_eq!(
            dependencies_of("components/sps30"),
            Some(serde_json::json!([
                { "name": "esp_driver_i2c", "version": "" },
                { "name": "log", "version": "" }
            ])),
            "a public and a private requirement, in the manifest's order: {json}"
        );
        // A component that requires nothing answers with an empty list rather than a missing key: the
        // card reads `[]` as "built on nothing else in the tree", and `null` as "not known".
        assert_eq!(
            dependencies_of("components/standalone"),
            Some(serde_json::json!([])),
            "{json}"
        );
    }

    /// A component's own `test/` harness is **not** a subproject.
    ///
    /// Every component ships one (`components/<name>/test/CMakeLists.txt`), and a nested file is named
    /// by its leaf — so two components that each have a harness were two subprojects called `test`, and
    /// because the UI identifies its rows by that name they were **one row** to anyone clicking them:
    /// selecting one highlighted both. The unit is the component directory; what lives inside it is the
    /// component's business. (`ramen` and `actors` both ship a harness, which is why a fresh library
    /// showed exactly this pair.)
    #[test]
    fn a_components_test_harness_is_not_a_subproject() {
        let analysis = ProjectAnalysis {
            project_root: "/tmp/sensors".to_string(),
            project_name: "sensors".to_string(),
            build_systems: vec![
                meta(
                    "CMake",
                    None,
                    "",
                    false,
                    vec![],
                    ProjectStructure::IdfLibrary,
                ),
                meta(
                    "CMake",
                    Some("ramen"),
                    "components/ramen",
                    false,
                    vec![],
                    ProjectStructure::Native,
                ),
                meta(
                    "CMake",
                    Some("ramen"),
                    "components/ramen/test",
                    false,
                    vec![],
                    ProjectStructure::Native,
                ),
                meta(
                    "CMake",
                    Some("actors"),
                    "components/actors",
                    false,
                    vec![],
                    ProjectStructure::Native,
                ),
                meta(
                    "CMake",
                    Some("actors"),
                    "components/actors/test",
                    false,
                    vec![],
                    ProjectStructure::Native,
                ),
            ],
            ..spire_gis_analysis()
        };

        let json = serialize_analysis(&analysis);
        let subprojects = json
            .get("subprojects")
            .and_then(serde_json::Value::as_array)
            .expect("subprojects");
        let paths: Vec<&str> = subprojects
            .iter()
            .filter_map(|s| s.get("path").and_then(|v| v.as_str()))
            .collect();
        let names: Vec<&str> = subprojects
            .iter()
            .filter_map(|s| s.get("name").and_then(|v| v.as_str()))
            .collect();

        // The components are there…
        assert!(paths.contains(&"components/ramen"), "{paths:?}");
        assert!(paths.contains(&"components/actors"), "{paths:?}");
        // …and nothing inside one is a project of its own.
        assert!(
            !paths.iter().any(|p| p.matches('/').count() > 1),
            "a component's own files are not subprojects: {paths:?}"
        );
        // The symptom, stated directly: no row called `test` at all — and so nothing for the UI to
        // give one id to.
        assert!(!names.contains(&"test"), "{names:?}");
    }

    /// An application's `main/` is its product. Same directory, opposite meaning — and the
    /// difference is the root's own declared structure, not the name of the directory.
    #[test]
    fn an_applications_main_stays_a_subproject() {
        let analysis = ProjectAnalysis {
            project_root: "/tmp/pm25-meter".to_string(),
            project_name: "pm25-meter".to_string(),
            build_systems: vec![
                meta(
                    "CMake",
                    None,
                    "",
                    false,
                    vec![],
                    ProjectStructure::IdfApplication,
                ),
                meta(
                    "CMake",
                    Some("main"),
                    "main",
                    false,
                    vec![],
                    ProjectStructure::Native,
                ),
            ],
            ..spire_gis_analysis()
        };

        let json = serialize_analysis(&analysis);
        assert!(
            subproject_paths(&json).contains(&"main".to_string()),
            "an application's main is its product, not a harness: {json}"
        );
    }

    /// An **application's** `components/<name>/` directories are components too — named by their own
    /// directory rather than by the `components/` wrapper.
    ///
    /// The library was the first to grow component rows, and the check that produced them asked the
    /// library's structure alone. An application shares the layout but not that flag, so every one of
    /// its components fell through to the generic branch and took its name from the first path segment
    /// — `components/air_quality` read as `components`, and the whole composition was one repeated row
    /// in the left pane. The unit is the directory, whichever ESP-IDF project it sits in.
    #[test]
    fn an_applications_components_are_named_by_their_directory() {
        let analysis = ProjectAnalysis {
            project_root: "/tmp/pm25-meter".to_string(),
            project_name: "pm25-meter".to_string(),
            build_systems: vec![
                meta(
                    "CMake",
                    None,
                    "",
                    false,
                    vec![],
                    ProjectStructure::IdfApplication,
                ),
                meta(
                    "CMake",
                    Some("air_quality"),
                    "components/air_quality",
                    false,
                    vec![],
                    ProjectStructure::Native,
                ),
                meta(
                    "CMake",
                    Some("messages"),
                    "components/messages",
                    false,
                    vec![],
                    ProjectStructure::Native,
                ),
            ],
            ..spire_gis_analysis()
        };

        let json = serialize_analysis(&analysis);
        let sp = json
            .get("subprojects")
            .and_then(serde_json::Value::as_array)
            .expect("subprojects");
        let named = |path: &str| {
            sp.iter()
                .find(|s| s.get("path").and_then(|v| v.as_str()) == Some(path))
                .map(|s| {
                    (
                        s.get("name").and_then(|v| v.as_str()).map(str::to_string),
                        s.get("kind").and_then(|v| v.as_str()).map(str::to_string),
                    )
                })
        };
        for name in ["air_quality", "messages"] {
            let path = format!("components/{name}");
            assert_eq!(
                named(&path),
                Some((Some(name.to_string()), Some("component".to_string()))),
                "an application's component is named by its directory: {json}"
            );
        }
        // The symptom, stated directly: nothing in the tree is called `components`.
        let names: Vec<&str> = sp
            .iter()
            .filter_map(|s| s.get("name").and_then(|v| v.as_str()))
            .collect();
        assert!(!names.contains(&"components"), "{names:?}");
    }

    fn subproject_paths(json: &serde_json::Value) -> Vec<String> {
        json.get("subprojects")
            .and_then(serde_json::Value::as_array)
            .map(|sp| {
                sp.iter()
                    .filter_map(|s| s.get("path").and_then(|v| v.as_str()))
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default()
    }
}

/// The descent decides what the project *is*: it becomes `ProjectAnalysis.project_root`, the project
/// name is that directory's own name, and every relative file path is resolved against it. Descend
/// one level too far and the tree, the name and the paths are all wrong together.
#[cfg(test)]
mod resolve_project_root_tests {
    use super::resolve_project_root;

    /// A directory with a build file of its own is the project — **whatever** the build system is.
    ///
    /// Pinned because an ESP-IDF component library's root holds exactly one non-hidden
    /// subdirectory, `main/`, which is its build harness. A check that only knew `Cargo.toml`
    /// descended straight into it, and `spire-idf` opened as a project called `main` whose only
    /// `CMakeLists.txt` registered a harness.
    #[test]
    fn a_project_with_one_component_does_not_descend_into_it() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("spire-idf");
        std::fs::create_dir_all(root.join("main")).unwrap();
        std::fs::write(root.join("CMakeLists.txt"), "project(spire-idf)\n").unwrap();
        std::fs::write(root.join("sdkconfig.defaults"), "").unwrap();
        std::fs::write(root.join("main").join("CMakeLists.txt"), "").unwrap();

        assert_eq!(resolve_project_root(&root), root);
    }

    /// The case the check was written for, still working: a Cargo project resolves to itself.
    #[test]
    fn a_cargo_project_resolves_to_itself() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("spire-gis");
        std::fs::create_dir_all(root.join("crates")).unwrap();
        std::fs::write(root.join("Cargo.toml"), "[workspace]\n").unwrap();

        assert_eq!(resolve_project_root(&root), root);
    }

    /// …and a **wrapper** — no build file of its own, one subdirectory — still descends into the
    /// project inside it. This is the double-nesting artifact the descent exists for.
    #[test]
    fn a_wrapper_still_descends_to_the_project_inside_it() {
        let tmp = tempfile::tempdir().unwrap();
        let outer = tmp.path().join("ai-traps-mcp");
        let inner = outer.join("ai-traps-mcp");
        std::fs::create_dir_all(&inner).unwrap();
        std::fs::write(inner.join("Cargo.toml"), "[package]\n").unwrap();

        assert_eq!(resolve_project_root(&outer), inner);
    }
}

/// The Monitor window runs the command this answers, so the answer is the contract: whatever
/// `install_for_build` decides, the arguments must end in `monitor` and the working directory must
/// be the project the caller named. These hold on a machine with no ESP-IDF at all (the `idf.py`
/// by-name case), which is the point — the structure must not depend on the machine.
#[cfg(test)]
mod idf_monitor_command_tests {
    use super::{is_executable, monitor_command, spire_idf_monitor_command};
    use crate::build::idf_env::IdfInstall;
    use std::ffi::{CStr, CString};
    use tempfile::TempDir;

    fn command_for(project: &str) -> serde_json::Value {
        let c_project = CString::new(project).unwrap();
        let ptr = unsafe { spire_idf_monitor_command(c_project.as_ptr()) };
        assert!(!ptr.is_null(), "the answer is always a command");
        let text = unsafe { CStr::from_ptr(ptr) }.to_string_lossy().to_string();
        unsafe { drop(CString::from_raw(ptr)) };
        serde_json::from_str(&text).expect("valid JSON")
    }

    #[test]
    fn the_monitor_command_names_monitor_and_the_project() {
        let json = command_for("/tmp/sen66-reader");
        assert_eq!(json["cwd"], "/tmp/sen66-reader");
        let args: Vec<&str> = json["args"]
            .as_array()
            .expect("args")
            .iter()
            .filter_map(|a| a.as_str())
            .collect();
        // The subcommand is the last argument of a named interpreter or script — and the shell's
        // `-c` word when nothing could be named, which is the fallback that says why.
        assert!(
            args.last()
                .is_some_and(|last| *last == "monitor" || *last == "exec idf.py monitor"),
            "{json}"
        );
        // No build-only options: the port is auto-detected exactly as `flash` auto-detects it, and
        // the baud comes from the project's `sdkconfig`.
        assert!(!args.contains(&"-p"), "{json}");
        assert!(!args.iter().any(|arg| arg.starts_with("-D")), "{json}");
    }

    #[test]
    fn the_answer_is_always_something_the_pty_can_exec() {
        let json = command_for("/tmp/sen66-reader");
        let program = json["program"].as_str().expect("program");
        // The PTY child is started with `execve`, which starts a *path* — never a bare name — and
        // says nothing when it cannot. A bare `idf.py` here is an empty Monitor window.
        assert!(is_executable(std::path::Path::new(program)), "{json}");
        assert_ne!(program, "idf.py", "{json}");
    }

    /// The tree an install leaves behind, with the two things [`monitor_command`] looks at:
    /// `tools/idf.py` and, when asked for, a venv's `bin/python`. Both are written **executable**,
    /// because that is the fact the selection turns on.
    fn fake_install(with_venv: bool) -> (TempDir, IdfInstall) {
        let temp = TempDir::new().unwrap();
        let idf_path = temp.path().join("esp-idf");
        std::fs::create_dir_all(idf_path.join("tools")).unwrap();
        executable_file(&idf_path.join("tools").join("idf.py"));
        let tools_path = temp.path().join("tools-root");
        std::fs::create_dir_all(&tools_path).unwrap();
        let python_env = with_venv.then(|| {
            let venv = tools_path.join("python_env").join("idf5_py3_env");
            std::fs::create_dir_all(venv.join("bin")).unwrap();
            executable_file(&venv.join("bin").join("python"));
            venv
        });
        (
            temp,
            IdfInstall {
                idf_path,
                tools_path,
                python_env,
            },
        )
    }

    fn executable_file(path: &std::path::Path) {
        std::fs::write(path, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    #[test]
    fn an_install_whose_venv_exists_runs_its_python_on_tools_idf_py() {
        let (_tree, install) = fake_install(true);
        let command = monitor_command(Some(&install));
        assert_eq!(
            command.program,
            install.python().unwrap().to_string_lossy().to_string(),
            "the venv's interpreter, named rather than left to the shebang"
        );
        assert_eq!(
            command.args,
            vec![
                install.idf_py().to_string_lossy().to_string(),
                "monitor".to_string()
            ]
        );
        assert!(
            command
                .env
                .iter()
                .any(|(key, value)| key == "IDF_PATH"
                    && *value == install.idf_path.to_string_lossy()),
            "{:?}",
            command.env
        );
    }

    #[test]
    fn an_install_with_no_venv_runs_the_script_itself() {
        let (_tree, install) = fake_install(false);
        let command = monitor_command(Some(&install));
        assert_eq!(
            command.program,
            install.idf_py().to_string_lossy().to_string()
        );
        assert_eq!(command.args, vec!["monitor".to_string()]);
    }

    #[test]
    fn no_install_at_all_is_a_shell_that_can_say_why() {
        let command = monitor_command(None);
        assert_eq!(command.program, "/bin/zsh");
        assert_eq!(
            command.args,
            vec![
                "-l".to_string(),
                "-c".to_string(),
                "exec idf.py monitor".to_string()
            ]
        );
        assert!(command.env.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_script_that_cannot_be_exec_d_is_not_named_directly() {
        use std::os::unix::fs::PermissionsExt;
        let (_tree, install) = fake_install(true);
        // Drop the executable bit: `execve` refuses the difference, and the refusal is silent.
        std::fs::set_permissions(install.idf_py(), std::fs::Permissions::from_mode(0o644)).unwrap();
        let command = monitor_command(Some(&install));
        assert_eq!(
            command.program, "/bin/zsh",
            "a script the kernel will not start is a window with nothing in it"
        );
        assert!(
            command.env.iter().any(|(key, _)| key == "IDF_PATH"),
            "the install's environment still goes to the shell: {:?}",
            command.env
        );
    }

    #[test]
    fn the_environment_is_key_value_pairs() {
        let json = command_for("/tmp/sen66-reader");
        for pair in json["env"].as_array().expect("env") {
            let pair = pair.as_array().expect("a pair");
            assert_eq!(pair.len(), 2, "a key and a value: {json}");
            assert!(pair[0].as_str().is_some_and(|k| !k.is_empty()), "{json}");
        }
    }

    #[test]
    fn a_null_project_answers_an_empty_cwd_rather_than_failing() {
        let ptr = unsafe { spire_idf_monitor_command(std::ptr::null()) };
        assert!(!ptr.is_null());
        let text = unsafe { CStr::from_ptr(ptr) }.to_string_lossy().to_string();
        unsafe { drop(CString::from_raw(ptr)) };
        let json: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(json["cwd"], "");
    }
}
