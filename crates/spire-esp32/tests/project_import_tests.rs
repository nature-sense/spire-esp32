// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! **A directory that lost its graph is imported, not deleted.**
//!
//! A project's graph is one per-project SeleneDB store (`<root>/.spire/data`) inside the project
//! directory. A startup check finds recent projects whose files survive but whose `<root>/.spire`
//! is gone; `project/import` gives such a directory its graph back from the file tree instead of
//! removing the files.
//!
//! Import is the same store init + analysis `project/open` runs, without making the project the one
//! in use: it does not set the shared root/analysis, does not start the file watcher or connect MCP
//! servers, and lets the graph's store handle go before it answers — so a project that is open is
//! never displaced, and the next `project/open` finds no lock to trip over.

use std::path::PathBuf;
use std::sync::Mutex;

use spire_actor::ActorSystem;
use spire_core::actors::MemoryGraphMessage as MgMsg;
use spire_core::subsystems::graph::memory_graph::MemoryGraphActor;
use spire_esp32::actors::{
    ChatActor, CoordinatorActor, CoordinatorFfiDeps, CoordinatorMessage, FfiSharedState, LlmActor,
    LlmRoleConfigs, McpClientActor, ProjectAnalyzerActor, SystemActor, ToolsActor,
};
use tokio::sync::{mpsc, oneshot};

mod common;

use common::mock_sender;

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

/// A coordinator wired the way the app wires it for an import at startup: the project graph is a
/// real actor, the analyzer is real (import ends in one), the rest of the dispatch deps are sinks.
/// `open_root` is what `project/open` would have left in `FfiSharedState` — `None` at startup.
async fn coordinator(
    system: &ActorSystem,
    project_graph: mpsc::Sender<MgMsg>,
    open_root: Option<PathBuf>,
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
    let (project_analyzer_tx, _) = system.spawn(ProjectAnalyzerActor::new());
    let (watcher_tx, _watcher_rx) = mpsc::channel(8);
    coord
        .send(CoordinatorMessage::SetFfiDeps {
            deps: Box::new(CoordinatorFfiDeps {
                memory_graph_tx: project_graph,
                knowledge_graph_tx: mock_sender(),
                library_graph_tx: mock_sender(),
                project_query_tx: mock_sender(),
                project_creation_tx: mock_sender(),
                project_analyzer_tx,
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
/// **Importing a directory rebuilds its graph, leaves the files, and lets the store go.**
#[tokio::test]
async fn importing_a_directory_builds_its_graph_and_leaves_the_files() {
    let project = tempfile::tempdir().expect("a temp project");
    let root = project.path().to_path_buf();
    let source = root.join("main.c");
    std::fs::write(&source, "int main(void) { return 0; }\n").expect("a source file");
    let data_dir = root.join(".spire").join("data");
    assert!(
        !root.join(".spire").exists(),
        "the directory starts with its files but no graph"
    );

    let system = ActorSystem::new();
    let (project_graph, _) = system.spawn(MemoryGraphActor::new());
    let coord = coordinator(&system, project_graph, None).await;

    let answer = route(
        &coord,
        "project/import",
        serde_json::json!({ "root": root }),
    )
    .await;
    assert_eq!(
        answer.get("error"),
        None,
        "the import is answered: {answer}"
    );
    assert!(
        data_dir.exists(),
        "the import created the project's store: {answer}"
    );
    assert!(source.exists(), "the file tree is untouched: {answer}");
    let resolved = answer["root"]
        .as_str()
        .expect("the analysis names its root");
    assert_eq!(
        std::path::Path::new(resolved).canonicalize().ok(),
        root.canonicalize().ok(),
        "the import reports the root it imported: {answer}"
    );

    // Import does not make the directory the open project: the shared state still says nothing is
    // open, and a close has nothing to release.
    let close = route(&coord, "project/close", serde_json::json!({})).await;
    assert_eq!(
        close["wasOpen"], false,
        "an import leaves no project open: {close}"
    );

    // The graph actor let the imported store go before answering, so a second actor can claim the
    // same store — the lock is free, exactly as it would be with no project open.
    let (second, _) = system.spawn(MemoryGraphActor::new());
    let (reply, ready) = oneshot::channel();
    second
        .send(MgMsg::Initialize {
            data_dir,
            reply_to: reply,
        })
        .await
        .expect("send Initialize");
    let reopened = ready.await.expect("init reply");
    assert!(
        reopened.is_ok(),
        "the imported store's writer lock was released: {reopened:?}"
    );
}
/// **Import refuses a missing directory and a project that is already open.**
///
/// One test because both cases build coordinators against the same process-wide library root
/// environment; keeping them together means no sibling can race the shared state.
#[tokio::test]
async fn an_import_is_refused_for_a_missing_directory_or_while_a_project_is_open() {
    let system = ActorSystem::new();

    // A directory that is gone has nothing to import — that is the orphan record `project/delete`
    // removes, not a project to give a graph to.
    let (graph_a, _) = system.spawn(MemoryGraphActor::new());
    let idle = coordinator(&system, graph_a, None).await;
    let missing = tempfile::tempdir().expect("a temp parent");
    let gone = missing.path().join("gone");
    let answer = route(&idle, "project/import", serde_json::json!({ "root": gone })).await;
    assert!(
        answer["error"]
            .as_str()
            .unwrap_or("")
            .contains("No project directory"),
        "a missing directory is refused, not created: {answer}"
    );

    // The filesystem root is refused, as `project/open` refuses it.
    let root_answer = route(&idle, "project/import", serde_json::json!({ "root": "/" })).await;
    assert!(
        root_answer["error"]
            .as_str()
            .unwrap_or("")
            .contains("not your home directory"),
        "the filesystem root is refused: {root_answer}"
    );

    // While one project is open the graph actor holds its store; an import for another directory is
    // refused rather than displacing it.
    let open_dir = tempfile::tempdir().expect("the open project");
    let other = tempfile::tempdir().expect("another project");
    std::fs::write(
        other.path().join("main.c"),
        "int main(void) { return 0; }\n",
    )
    .expect("a source file");
    let (graph_b, _) = system.spawn(MemoryGraphActor::new());
    let busy = coordinator(&system, graph_b, Some(open_dir.path().to_path_buf())).await;
    let busy_answer = route(
        &busy,
        "project/import",
        serde_json::json!({ "root": other.path() }),
    )
    .await;
    assert!(
        busy_answer["error"]
            .as_str()
            .unwrap_or("")
            .contains("another one is open"),
        "an import does not displace the open project: {busy_answer}"
    );
    assert!(
        !other.path().join(".spire").exists(),
        "the refused import touched nothing on disk: {busy_answer}"
    );
}
