// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! **Deleting a project leaves nothing behind.**
//!
//! A project's graph is one per-project SeleneDB store (`<root>/.spire/data`) beside its logs and
//! snapshots under `<root>/.spire`; every project-owned record lives there, and the graph sits
//! inside the project, so the prune is the project directory itself — graph and files go in one
//! step. The other two stores are shared and must be refused: the user-level knowledge store and
//! the component library's own store (`<libraryRoot>/.spire/data`).
//!
//! The project graph here is a **real `MemoryGraphActor`**, because its writer lock is the subject:
//! `project/open` claims the store, and both `project/close` and deleting the open project have to
//! let it go before the directory can be unlinked or reopened under another root.

use std::sync::Mutex;

use spire_actor::ActorSystem;
use spire_core::actors::MemoryGraphMessage as MgMsg;
use spire_core::subsystems::graph::memory_graph::MemoryGraphActor;
use spire_esp32::actors::{
    ChatActor, CoordinatorActor, CoordinatorFfiDeps, CoordinatorMessage, FfiSharedState, LlmActor,
    LlmRoleConfigs, McpClientActor, SystemActor, ToolsActor,
};
use tokio::sync::{mpsc, oneshot};

mod common;

use common::mock_sender;

/// `Initialize`, creating the directory first as `project/open` does. Returns the actor's answer
/// rather than panicking, so a second actor's attempt to claim a still-locked store is observable.
async fn try_init_graph(
    graph: &mpsc::Sender<MgMsg>,
    data_dir: &std::path::Path,
) -> Result<(), String> {
    std::fs::create_dir_all(data_dir).map_err(|e| e.to_string())?;
    let (reply, ready) = oneshot::channel();
    graph
        .send(MgMsg::Initialize {
            data_dir: data_dir.to_path_buf(),
            reply_to: reply,
        })
        .await
        .map_err(|e| e.to_string())?;
    ready
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}

async fn init_graph(graph: &mpsc::Sender<MgMsg>, data_dir: &std::path::Path) {
    try_init_graph(graph, data_dir)
        .await
        .expect("the store opens");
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

/// A coordinator wired the way the app wires it: the project graph is the real actor passed in,
/// the rest of the dispatch deps are sinks. `open_root` is what `project/open` would have left in
/// `FfiSharedState`.
async fn coordinator(
    system: &ActorSystem,
    project_graph: mpsc::Sender<MgMsg>,
    open_root: Option<std::path::PathBuf>,
) -> mpsc::Sender<CoordinatorMessage> {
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
        project_graph.clone(),
        mock_sender(),
        mock_sender(),
        mock_sender(),
        mock_sender(),
        mock_sender(),
    ));
    let (watcher_tx, _watcher_rx) = mpsc::channel(8);
    coord
        .send(CoordinatorMessage::SetFfiDeps {
            deps: Box::new(CoordinatorFfiDeps {
                memory_graph_tx: project_graph,
                knowledge_graph_tx: mock_sender(),
                library_graph_tx: mock_sender(),
                project_query_tx: mock_sender(),
                project_creation_tx: mock_sender(),
                project_analyzer_tx: mock_sender(),
                project_build_tx: mock_sender(),
                project_sync_tx: mock_sender(),
                tools_watcher_tx: mock_sender(),
                rag_tx: mock_sender(),
            }),
            state: Box::new(FfiSharedState {
                project_root: Mutex::new(open_root),
                analysis: Mutex::new(None),
                watcher_out_tx: watcher_tx,
            }),
        })
        .await
        .expect("send SetFfiDeps");
    coord
}

/// **Deleting the open project removes it — graph and files together — and lets go of the store.**
#[tokio::test]
async fn deleting_the_open_project_releases_its_store_and_removes_it() {
    let project = tempfile::tempdir().expect("a temp project");
    let root = project.path().to_path_buf();
    let source = root.join("main.c");
    std::fs::write(&source, "int main(void) { return 0; }\n").expect("a source file");
    let data_dir = root.join(".spire").join("data");

    let system = ActorSystem::new();
    let (project_graph, _) = system.spawn(MemoryGraphActor::new());
    init_graph(&project_graph, &data_dir).await;
    let coord = coordinator(&system, project_graph.clone(), Some(root.clone())).await;

    let answer = route(
        &coord,
        "project/delete",
        serde_json::json!({ "root": root }),
    )
    .await;
    assert_eq!(
        answer.get("error"),
        None,
        "the delete is answered: {answer}"
    );
    assert_eq!(answer["deleted"], true, "{answer}");
    assert!(
        !root.exists(),
        "the project directory, its store, logs and snapshots are gone in one step: {answer}"
    );
    assert!(!source.exists(), "the files went with the graph: {answer}");
    assert_eq!(
        answer.get("files"),
        None,
        "there is no separate files half any more: {answer}"
    );

    // The shared root was cleared with the store: a close now has nothing to release.
    let close = route(&coord, "project/close", serde_json::json!({})).await;
    assert_eq!(
        close["wasOpen"], false,
        "the deleted project is no longer the open one: {close}"
    );
}

/// **Closing a project releases the store's writer lock** — the handle `project/open` took.
///
/// The store stays on disk, so the only thing that lets a second actor claim it is the release;
/// before `project/close` existed, `closeProject` reset Swift state and the lock lived until the
/// next open.
#[tokio::test]
async fn closing_a_project_releases_its_store_so_another_actor_can_open_it() {
    let project = tempfile::tempdir().expect("a temp project");
    let root = project.path().to_path_buf();
    let data_dir = root.join(".spire").join("data");

    let system = ActorSystem::new();
    let (project_graph, _) = system.spawn(MemoryGraphActor::new());
    init_graph(&project_graph, &data_dir).await;
    let coord = coordinator(&system, project_graph.clone(), Some(root.clone())).await;

    let closed = route(&coord, "project/close", serde_json::json!({})).await;
    assert_eq!(closed.get("error"), None, "the close is answered: {closed}");
    assert_eq!(closed["closed"], true, "{closed}");
    assert_eq!(closed["wasOpen"], true, "a project was open: {closed}");

    let (second, _) = system.spawn(MemoryGraphActor::new());
    let reopened = try_init_graph(&second, &data_dir).await;
    assert!(
        reopened.is_ok(),
        "close released the writer lock: {reopened:?}"
    );

    let again = route(&coord, "project/close", serde_json::json!({})).await;
    assert_eq!(
        again["wasOpen"], false,
        "a second close is a no-op: {again}"
    );
}

/// **A project that is not the open one is deleted whole too**: the graph store and the files go
/// together, with no separate metadata-only half to choose between.
#[tokio::test]
async fn deleting_a_project_removes_its_files_and_store_in_one_step() {
    let project = tempfile::tempdir().expect("a temp project");
    let root = project.path().to_path_buf();
    std::fs::write(root.join("main.c"), "int main(void) { return 0; }\n").expect("a source file");
    std::fs::create_dir_all(root.join(".spire").join("data")).expect("a store directory");

    let system = ActorSystem::new();
    let (project_graph, _) = system.spawn(MemoryGraphActor::new());
    let coord = coordinator(&system, project_graph, None).await;

    let answer = route(
        &coord,
        "project/delete",
        serde_json::json!({ "root": root }),
    )
    .await;
    assert_eq!(
        answer.get("error"),
        None,
        "the delete is answered: {answer}"
    );
    assert_eq!(answer["deleted"], true, "{answer}");
    assert!(
        !root.exists(),
        "the project directory and its store are both gone: {answer}"
    );
    let removed = answer["removed"].as_array().expect("the removed list");
    assert_eq!(
        removed.len(),
        1,
        "the one target is the project directory: {answer}"
    );
}

/// **The shared stores and the filesystem are refused; a missing root is a no-op.**
///
/// One test because `SPIRE_LIBRARY_ROOT` is process-wide: splitting the library case out would let
/// it race a sibling that constructs a coordinator at the same time.
#[tokio::test]
async fn the_shared_stores_and_the_filesystem_are_refused() {
    let library = tempfile::tempdir().expect("a temp library");
    std::env::set_var("SPIRE_LIBRARY_ROOT", library.path());

    let system = ActorSystem::new();
    let (project_graph, _) = system.spawn(MemoryGraphActor::new());
    let coord = coordinator(&system, project_graph, None).await;

    let filesystem = route(&coord, "project/delete", serde_json::json!({ "root": "/" })).await;
    assert!(
        filesystem["error"]
            .as_str()
            .unwrap_or("")
            .contains("filesystem root"),
        "{filesystem}"
    );

    if let Some(home) = std::env::var_os("HOME") {
        let home_answer = route(
            &coord,
            "project/delete",
            serde_json::json!({ "root": home.to_string_lossy() }),
        )
        .await;
        assert!(
            home_answer["error"]
                .as_str()
                .unwrap_or("")
                .contains("home directory"),
            "{home_answer}"
        );
    }

    let library_answer = route(
        &coord,
        "project/delete",
        serde_json::json!({ "root": library.path() }),
    )
    .await;
    assert!(
        library_answer["error"]
            .as_str()
            .unwrap_or("")
            .contains("component library"),
        "{library_answer}"
    );
    assert!(
        library.path().exists(),
        "the library's store is untouched: {library_answer}"
    );

    let missing = route(
        &coord,
        "project/delete",
        serde_json::json!({ "root": library.path().join("missing") }),
    )
    .await;
    assert_eq!(missing.get("error"), None, "{missing}");
    assert_eq!(
        missing["deleted"], true,
        "a repeated delete is a no-op: {missing}"
    );
    assert_eq!(
        missing["removed"].as_array().map(|r| r.len()),
        Some(0),
        "nothing existed to remove: {missing}"
    );

    std::env::remove_var("SPIRE_LIBRARY_ROOT");
}
