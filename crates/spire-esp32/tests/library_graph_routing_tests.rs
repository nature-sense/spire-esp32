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
//! The provenance check rides on the same two reads: a row carries the sentences that say why its
//! record cannot be followed, and so does the pane's overview — one check, asked of the spec the read
//! already holds. The three verbs that *act* on it (`idf-component/audit`, `.../repair`,
//! `.../backfill`) are answered here too, by the same door: they used to be forwarded to the build
//! manager, which holds only the project graph, so each answered `GraphDb not initialized` and the
//! Components sheet's three buttons did nothing.
//!
//! The **revision** rides through the same door (`idf-component/spec`, or `idf_component_spec` by tool
//! name): it is the one verb here that *writes* the record the other three read, and a write that
//! landed in a different store from the read is a revision nobody sees — the sheet would report a
//! corrected contract while the audit kept describing the old one.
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
    ChatActor, CoordinatorActor, CoordinatorFfiDeps, CoordinatorMessage, FfiSharedState, LlmActor,
    LlmRoleConfigs, McpClientActor, SystemActor, ToolsActor,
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
            deps: Box::new(CoordinatorFfiDeps {
                memory_graph_tx: mock_sender(),
                knowledge_graph_tx: mock_sender(),
                library_graph_tx: library_graph.clone(),
                project_query_tx: mock_sender(),
                project_creation_tx: mock_sender(),
                project_analyzer_tx: mock_sender(),
                project_build_tx: mock_sender(),
                project_sync_tx: mock_sender(),
                tools_watcher_tx: mock_sender(),
                rag_tx: mock_sender(),
            }),
            state: Box::new(FfiSharedState {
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
    // The row carries the record's own finding, in the check's words: a driver naming no device is a
    // contract nothing can follow, and a list that drew it silently would be the last place to learn.
    assert_eq!(
        rows[0]["problems"][0], "is a driver but names no device",
        "the row says why the record cannot be followed: {answer}"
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
    // …and the same finding the row carries, so the pane opened on the component can say it without a
    // second call — one check, asked of the spec this read already holds.
    assert_eq!(
        spec["problems"][0], "is a driver but names no device",
        "the pane's overview says why the record cannot be followed: {spec}"
    );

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

    // ── The provenance doors ──
    //
    // The same record, through the three verbs the Components sheet offers, routed by their dashed
    // names and by the tool names a model asks for. What they say about `sps30` is the fixture's own
    // state — a driver that names no device — which is a record whose provenance cannot be followed.
    let audit = route(
        &coord,
        "idf-component/audit",
        serde_json::json!({ "root": root }),
    )
    .await;
    assert_eq!(
        audit.get("error"),
        None,
        "the audit is dispatched, not answered with `Method not found`: {audit}"
    );
    assert_eq!(audit["audited"], 1, "the tree's one component: {audit}");
    assert_eq!(
        audit["components"][0]["origin"], "graph",
        "the spec the library's store holds, not an implied one: {audit}"
    );
    assert_eq!(
        audit["problems"], 1,
        "a driver naming no device is what the check calls unfollowable: {audit}"
    );
    assert_eq!(
        audit["components"][0]["problems"][0], "is a driver but names no device",
        "the finding is the check's own sentence: {audit}"
    );

    // A repair refuses it — there is no device to key `device-facts` by, so nothing is computable and
    // nothing is written. A refusal is an answer: it arrives as `refused` with the reason, beside a
    // count that says no component was touched.
    let repair = route(
        &coord,
        "idf-component/repair",
        serde_json::json!({ "root": root, "name": "sps30" }),
    )
    .await;
    assert_eq!(
        repair.get("error"),
        None,
        "the repair is dispatched: {repair}"
    );
    assert_eq!(repair["refused"], 1, "{repair}");
    assert_eq!(repair["repaired"], 0, "a refusal writes nothing: {repair}");
    assert_eq!(repair["components"][0]["outcome"], "refused", "{repair}");
    assert!(
        repair["components"][0]["reason"]
            .as_str()
            .unwrap_or("")
            .contains("names no device"),
        "the refusal says why, in the check's words: {repair}"
    );

    // ── The same two doors under the **tool names** a model asks for ──
    //
    // This is the route a chat turn's audit stage takes: the component flow enters `Auditing` when a
    // fill is kept, and the call it then makes is `idf_component_audit` with `name` and **no `root`**
    // — the model is never told a machine path, so an omitted root means the library the tree is
    // showing. Routed to the build manager instead of here, that call would read the project graph,
    // which has no project open, and the stage would answer `GraphDb not initialized` on the one
    // component it exists for. So the assertion is the finding itself, not merely that something
    // came back.
    let tool_audit = route(
        &coord,
        "tools/call",
        serde_json::json!({ "tool": "idf_component_audit", "args": { "name": "sps30" } }),
    )
    .await;
    assert_eq!(
        tool_audit.get("error"),
        None,
        "the audit is dispatched under its tool name with no project open: {tool_audit}"
    );
    // The root an omitted argument resolves to is the one the app resolves — the library the tree is
    // showing. Compared as paths, because `library_root()` canonicalises and a temp directory on
    // macOS is a symlink away from the string the test wrote.
    assert_eq!(
        std::path::Path::new(tool_audit["root"].as_str().unwrap_or_default()),
        spire_esp32::library::library_root().as_path(),
        "an omitted root is the library the tree shows: {tool_audit}"
    );
    assert_eq!(
        tool_audit["audited"], 1,
        "`name` asks about one: {tool_audit}"
    );
    assert_eq!(
        tool_audit["components"][0]["problems"][0], "is a driver but names no device",
        "the flow's audit reads the library's own store, not an unopened project: {tool_audit}"
    );
    // …and the repair, which the flow calls only when the person asks for the correction. This one
    // is refused — `sps30` names no device — and a refusal has to arrive as an answer about the
    // component so the stage can quote its reason rather than closing the flow on an error.
    let tool_repair = route(
        &coord,
        "tools/call",
        serde_json::json!({ "tool": "idf_component_repair", "args": { "name": "sps30" } }),
    )
    .await;
    assert_eq!(
        tool_repair.get("error"),
        None,
        "the repair is dispatched under its tool name too: {tool_repair}"
    );
    assert_eq!(
        tool_repair["components"][0]["outcome"], "refused",
        "nothing is computable for a record with no device: {tool_repair}"
    );

    // The backfill reads the table for the rows this project has, and leaves this one exactly as it
    // was: the graph already holds a spec, and changing a record is `idf_component_spec`'s business.
    let backfill = route(
        &coord,
        "tools/call",
        serde_json::json!({ "tool": "idf_component_backfill", "args": { "root": root } }),
    )
    .await;
    assert_eq!(
        backfill.get("error"),
        None,
        "the backfill is dispatched under its tool name too: {backfill}"
    );
    assert_eq!(backfill["written"], 0, "nothing was blank: {backfill}");
    let sps30 = backfill["components"]
        .as_array()
        .expect("a components list")
        .iter()
        .find(|c| c["component"] == "sps30")
        .unwrap_or_else(|| panic!("the table describes sps30: {backfill}"));
    assert_eq!(sps30["outcome"], "kept", "{backfill}");
    assert!(
        sps30["reason"]
            .as_str()
            .unwrap_or("")
            .contains("already holds a spec"),
        "the reason says which source kept it: {backfill}"
    );
    // …and the record every door just read is still the one the fill wrote.
    assert_eq!(
        route(
            &coord,
            "project/componentSpec",
            serde_json::json!({ "root": root, "name": "sps30" }),
        )
        .await["spec"]["description"],
        "Read PM2.5 from the SPS30 over I2C.",
        "a refused repair and a kept backfill both leave the record alone"
    );

    // ── The revision door ──
    //
    // `idf_component_spec` is a **write**, and it takes the door the three reads take. Called by its
    // tool name with **no `root`**, which is how a chat turn corrects a fill: the record it revises is
    // the one those reads just answered from. Routed to the build manager it would land in the project
    // graph — `GraphDb not initialized` with no project open, or a record the library's reads never
    // see — so the assertion is not that the call returns, but that the *other* doors read back what
    // it wrote.
    let revised = route(
        &coord,
        "tools/call",
        serde_json::json!({
            "tool": "idf_component_spec",
            "args": {
                "name": "sps30",
                "description": "Read PM2.5 and PM10 from the SPS30 over I2C.",
                "part": "sps30",
                "bus": "i2c",
                "address": "0x69"
            }
        }),
    )
    .await;
    assert_eq!(
        revised.get("error"),
        None,
        "the revision is dispatched with no project open: {revised}"
    );
    assert_eq!(revised["component"], "sps30", "{revised}");
    assert_eq!(
        revised["source"], "filled",
        "a revision keeps the door the spec arrived through: {revised}"
    );
    assert_eq!(
        std::path::Path::new(revised["root"].as_str().unwrap_or_default()),
        spire_esp32::library::library_root().as_path(),
        "an omitted root is the library the tree shows: {revised}"
    );

    // The read door, on the same record: the prose and the device are the revised ones.
    let reread = route(
        &coord,
        "project/componentSpec",
        serde_json::json!({ "root": root, "name": "sps30" }),
    )
    .await;
    assert_eq!(
        reread["spec"]["description"], "Read PM2.5 and PM10 from the SPS30 over I2C.",
        "the revision is in the record `project/componentSpec` reads: {reread}"
    );
    assert_eq!(
        reread["spec"]["device"]["part"], "sps30",
        "the device it named came with it: {reread}"
    );
    assert_eq!(
        reread["spec"]["device"]["bus"], "i2c",
        "lower-cased as the add normalises it: {reread}"
    );

    // …and the audit, which is the stage the revision exists for. The finding changed rather than
    // vanished — the driver now names a part, and what it lacks is that part's document — which is
    // only observable if the check reads the store the revision wrote.
    let reaudit = route(
        &coord,
        "tools/call",
        serde_json::json!({ "tool": "idf_component_audit", "args": { "name": "sps30" } }),
    )
    .await;
    assert_eq!(
        reaudit["problems"], 1,
        "the old finding is gone and one remains: {reaudit}"
    );
    assert_eq!(
        reaudit["components"][0]["problems"][0],
        "is a driver for 'sps30' but records no device-facts document of its own",
        "the audit describes the revised record, not the fill it replaced: {reaudit}"
    );

    // ── The dashed spelling of the same write ──
    //
    // `idf-component/spec` is what a Components-sheet button sends, and it has to be the same door: the
    // sheet names no machine path either, so a revision that only worked through `tools/call` would
    // leave the button writing a store no read looks at. Only the invariants are stated here, which
    // tests the other half of the contract — a revision does not clear a field it says nothing about.
    let dashed = route(
        &coord,
        "idf-component/spec",
        serde_json::json!({
            "name": "sps30",
            "invariants": ["Never report a reading the sensor did not make."]
        }),
    )
    .await;
    assert_eq!(
        dashed.get("error"),
        None,
        "the dashed spelling is a record door too, not `Method not found`: {dashed}"
    );
    assert_eq!(
        dashed["source"], "filled",
        "the door the spec arrived through survives the spelling it is revised through: {dashed}"
    );
    let after_dashed = route(
        &coord,
        "project/componentSpec",
        serde_json::json!({ "root": root, "name": "sps30" }),
    )
    .await;
    assert_eq!(
        after_dashed["spec"]["invariants"][0], "Never report a reading the sensor did not make.",
        "the dashed revision is in the record the reads answer from: {after_dashed}"
    );
    assert_eq!(
        after_dashed["spec"]["description"], "Read PM2.5 and PM10 from the SPS30 over I2C.",
        "a field the revision does not mention is left as the last one stated it: {after_dashed}"
    );
}
