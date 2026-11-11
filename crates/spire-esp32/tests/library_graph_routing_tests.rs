// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! **Foundation's Components Library, before any project is open.**
//!
//! The library screen reads three things about its own components — their status rows
//! (`project/componentStatus`), one component's spec (`project/componentSpec`) and its edit history
//! (`idf-component/history`) — and all three used to be answered from the **project** graph, which
//! is only initialised by `project/open`. Before a project was opened they answered
//! `GraphDb not initialized`, the UI turned that into an empty list, and the library looked like it
//! had never been filled.
//!
//! What the fix is: the library's records live in the library's own store
//! (`<libraryRoot>/.spire/data`), so a read for the library root is routed to the library graph —
//! spawned at startup, opened lazily on the first read. This test is the seam: a library whose store
//! holds a decided spec, no project open, and the tree's component list arriving with that spec's
//! state on it.
//!
//! The project graph here is a **real actor with nothing open**, which is the cold launch exactly —
//! a mock that dropped messages would fail the same way, but this one fails with the honest
//! `GraphDb not initialized` the bug produced.

use std::sync::{Arc, Mutex};

use spire_actor::registry::ServiceRegistry;
use spire_actor::ActorSystem;
use spire_core::actors::{Actor, MemoryGraphMessage as MgMsg};
use spire_core::subsystems::graph::memory_graph::MemoryGraphActor;
use spire_esp32::actors::{
    ChatActor, CoordinatorActor, CoordinatorMessage, FfiSharedState, LlmActor, LlmRoleConfigs,
    McpClientActor, SystemActor, ToolsActor,
};
use spire_esp32::build::edit_history;
use spire_esp32::build::idf_projects::{component_kind_line, ComponentKind};
use spire_esp32::subsystems::project::component_persist::{
    decide_component_spec, store_component_spec,
};
use spire_esp32::subsystems::project::component_spec::{ComponentSource, ComponentSpec};
use tokio::sync::{mpsc, oneshot};

mod common;

use common::mock_sender;

/// `Initialize`, creating the directory first as every caller does (`project/open`,
/// `component_graph_for`).
async fn init_graph(graph: &mpsc::Sender<MgMsg>, data_dir: &std::path::Path) {
    std::fs::create_dir_all(data_dir).expect("the store directory");
    let (reply, ready) = oneshot::channel();
    graph
        .send(MgMsg::Initialize {
            data_dir: data_dir.to_path_buf(),
            reply_to: reply,
        })
        .await
        .expect("send Initialize");
    ready.await.expect("init reply").expect("init");
}

/// Let go of the store — the hand-over `project/open` on the library performs.
async fn release_graph(graph: &mpsc::Sender<MgMsg>) {
    let (reply, ready) = oneshot::channel();
    graph
        .send(MgMsg::Release { reply_to: reply })
        .await
        .expect("send Release");
    ready.await.expect("release reply").expect("release");
}

/// One RPC through the coordinator's router, as the UI makes it.
async fn route(
    coord: &mpsc::Sender<CoordinatorMessage>,
    method: &str,
    params: serde_json::Value,
) -> serde_json::Value {
    let (reply, ready) = oneshot::channel();
    coord
        .send(CoordinatorMessage::HandleRequest {
            method: method.to_string(),
            params,
            response_tx: reply,
        })
        .await
        .expect("send request");
    ready.await.expect("request reply")
}

/// **The library's own store answers, with no project open.**
///
/// One test rather than three: `SPIRE_LIBRARY_ROOT` is process-wide, and splitting this across
/// tests in one binary would make them race for it.
#[tokio::test]
async fn the_components_library_reads_its_own_store_before_any_project_is_opened() {
    let library = tempfile::tempdir().expect("a temp library");
    let component = library.path().join("components").join("sps30");
    std::fs::create_dir_all(&component).expect("the component's directory");
    std::fs::write(
        component.join("CMakeLists.txt"),
        format!("{}\n", component_kind_line(ComponentKind::Driver)),
    )
    .expect("the manifest");
    let root = library.path().to_string_lossy().to_string();

    // The library root the coordinator resolves is this one — the path the UI passes is this one.
    std::env::set_var("SPIRE_LIBRARY_ROOT", library.path());

    // What a fill leaves behind: the spec and the decision that ratified it. Written by one handle
    // and then let go, which is the hand-over `project/open` performs before the app runs.
    {
        let (seed_tx, seed_rx) = mpsc::channel(64);
        let _join = MemoryGraphActor::new().spawn(seed_rx);
        init_graph(&seed_tx, &library.path().join(".spire").join("data")).await;
        let spec = ComponentSpec {
            description: "Read PM2.5 from the SPS30 over I2C.".to_string(),
            ..ComponentSpec::new("sps30", ComponentKind::Driver)
        };
        let library_name = edit_history::library_name(&root);
        store_component_spec(&seed_tx, &library_name, &spec)
            .await
            .expect("the spec is stored");
        decide_component_spec(&seed_tx, &library_name, &spec, ComponentSource::Filled)
            .await
            .expect("the spec is decided");
        release_graph(&seed_tx).await;
    }

    let system = ActorSystem::new();
    // **No project open**: a real project graph, never initialised — the cold launch.
    let (project_graph, _) = system.spawn(MemoryGraphActor::new());
    // The library graph as `ffi.rs` spawns it: registered, nothing open until a read needs it.
    let (library_graph, _) = system.spawn(MemoryGraphActor::new());
    let registry = Arc::new(ServiceRegistry::new());
    let _ = registry.register::<MgMsg>("library_graph", library_graph.clone());

    let (chat_tx, _) = system.spawn(ChatActor::new());
    let (tools_tx, _) = system.spawn(ToolsActor::new(mock_sender()));
    let (mcp_tx, _) = system.spawn(McpClientActor::new());
    let (llm_tx, _) = system.spawn(LlmActor::new(LlmRoleConfigs::default()));
    let (system_tx, _) = system.spawn(SystemActor::new());
    let (coord, _) = system.spawn(CoordinatorActor::new(
        chat_tx,
        tools_tx,
        mcp_tx,
        llm_tx,
        system_tx,
        project_graph,
        mock_sender(),
        mock_sender(),
        mock_sender(),
        mock_sender(),
        mock_sender(),
    ));
    let (watcher_tx, _watcher_rx) = mpsc::channel(8);
    coord
        .send(CoordinatorMessage::SetFfiDeps {
            registry: registry.clone(),
            state: Arc::new(FfiSharedState {
                project_root: Mutex::new(None),
                analysis: Mutex::new(None),
                watcher_out_tx: watcher_tx,
            }),
        })
        .await
        .expect("send SetFfiDeps");

    // ── The list ──
    let answer = route(
        &coord,
        "project/componentStatus",
        serde_json::json!({ "root": root }),
    )
    .await;
    assert_eq!(
        answer.get("error"),
        None,
        "a library is readable with no project open: {answer}"
    );
    let rows = answer["components"]
        .as_array()
        .unwrap_or_else(|| panic!("the list is an array: {answer}"));
    assert_eq!(rows.len(), 1, "the tree's one component: {answer}");
    assert_eq!(rows[0]["name"], "sps30");
    assert_eq!(
        rows[0]["fill"], "filled",
        "the spec the library's own store holds, not an implied one: {answer}"
    );
    assert_eq!(
        rows[0]["freshness"]["state"], "current",
        "the decision beside the spec is the library's too: {answer}"
    );

    // ── The one component ──
    let spec = route(
        &coord,
        "project/componentSpec",
        serde_json::json!({ "root": root, "name": "sps30" }),
    )
    .await;
    assert_eq!(spec.get("error"), None, "the spec is readable: {spec}");
    assert_eq!(
        spec["spec"]["description"], "Read PM2.5 from the SPS30 over I2C.",
        "the stored fill prose, from the library's store: {spec}"
    );
    assert_eq!(spec["stored"], true, "and it is a stored spec: {spec}");

    // ── The history ──
    let history = route(
        &coord,
        "idf-component/history",
        serde_json::json!({ "root": root, "name": "sps30" }),
    )
    .await;
    assert_eq!(
        history["success"], true,
        "the history reads the library's store rather than failing on an unopened graph: {history}"
    );
}
