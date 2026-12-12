// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! **The gap refill, through the doors a caller actually knocks on.**
//!
//! Two doors run it: `createProject/BuildComposition`, which refuses to build a tree that disagrees with its
//! design, and `createProject/VerifyApplication`, which is the leg the wizard calls between its fill and its
//! build. They share one loop (`CoordinatorActor::settle_composition_gaps`), and what differs is the answer
//! each wraps around it — a gate that opens the build or refuses, and a verdict beside `freshness`.
//!
//! The pure half of the refill is unit-tested where it lives (`generic_helpers`: which gap names which
//! file, and what a gap cannot reach). What only a run can answer is the wiring: that the refusal carries
//! the gaps and the permission, that the model is asked about *that* file, that its answer goes through the
//! fill's own normalizer, that the gate is asked again afterwards, and — the two verdicts a loop has — that
//! a round which does not help is put back byte for byte while one that does is kept, and that a second
//! round is handed what the first left.
//!
//! The tree is a **real scaffold** of the worked example with one mistake a fill really made — the two
//! peers a `spawn` takes, handed over in the wrong order — so the gap this clears is the live one:
//! `main/main.cpp:NN passes (…) to `touch::Touch`, but its constructor takes (…)`. The model is the only
//! thing replaced, by a fake endpoint (`tests/common`), exactly as the `modify/code` and `system_flow`
//! tests do: the real `LlmActor`, the real tree-sitter gate and the real coordinator.
//!
//! The memory graph is real too, because the permission model is what a refill has instead of trust: the
//! `ScaffoldSpec` is stored beside the composition the way `project_creation` stores it, and read back by
//! the leg that repairs.

use spire_actor::ActorSystem;
use spire_core::subsystems::graph::memory_graph::{MemoryGraphActor, MemoryGraphMessage};
use spire_esp32::actors::{
    ChatActor, CoordinatorActor, CoordinatorMessage, LlmActor, LlmConfig, LlmRoleConfigs,
    McpClientActor, SystemActor, ToolsActor,
};
use spire_esp32::build::application_spec::{examples, parse_spec, ApplicationSpec, UnitSource};
use spire_esp32::build::board_compat::{BoardReport, PinSignal, ResourceWiring};
use spire_esp32::build::idf_projects::{application_scaffold, application_scaffold_with_board};
use spire_esp32::build::ScaffoldOutput;
use spire_esp32::subsystems::build::build_manager::ScaffoldSpec;
use spire_esp32::subsystems::project::composition_graph;
use spire_esp32::subsystems::project::composition_persist::{
    store_composition_graph, store_scaffold_spec,
};
use tokio::sync::mpsc;

mod common;

use common::{fake_llm, fake_llm_logging, mock_sender};

/// A real memory graph, initialized in a temporary directory so nothing outlives the test.
async fn memory_graph(
    system: &ActorSystem,
    dir: &std::path::Path,
) -> mpsc::Sender<MemoryGraphMessage> {
    let (tx, _handle) = system.spawn(MemoryGraphActor::new());
    let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
    tx.send(MemoryGraphMessage::InitializeInMemory {
        data_dir: dir.to_path_buf(),
        reply_to: reply_tx,
    })
    .await
    .expect("the memory graph actor is alive");
    reply_rx
        .await
        .expect("the graph answers its initialization")
        .expect("the graph initializes");
    tx
}

/// The coordinator, wired to `url` for every model role and to `graph` for every graph read.
async fn app(
    url: &str,
    graph: mpsc::Sender<MemoryGraphMessage>,
) -> mpsc::Sender<CoordinatorMessage> {
    let system = ActorSystem::new();
    let (chat_tx, _) = system.spawn(ChatActor::new());
    let (tools_tx, _) = system.spawn(ToolsActor::new(mock_sender()));
    let (mcp_tx, _) = system.spawn(McpClientActor::new());
    // One scripted endpoint for every role: these runs hold the model's text constant, so which entry
    // serves a request is not the subject.
    let (llm_tx, _) = system.spawn(LlmActor::new(LlmRoleConfigs::all_from(LlmConfig {
        api_url: url.to_string(),
        api_key: "test-key".to_string(),
        ..LlmConfig::default()
    })));
    let (system_tx, _) = system.spawn(SystemActor::new());
    let (coord_tx, _handle) = system.spawn(CoordinatorActor::new(
        chat_tx,
        tools_tx,
        mcp_tx,
        llm_tx,
        system_tx,
        graph,
        mock_sender(),
        mock_sender(),
        mock_sender(),
        mock_sender(),
        mock_sender(),
    ));
    coord_tx
}

/// Send one request and wait for the coordinator's answer.
async fn call(
    coord: &mpsc::Sender<CoordinatorMessage>,
    method: &str,
    params: serde_json::Value,
) -> serde_json::Value {
    let (tx, rx) = tokio::sync::oneshot::channel();
    coord
        .send(CoordinatorMessage::HandleRequest {
            method: method.to_string(),
            params,
            response_tx: tx,
        })
        .await
        .expect("the coordinator is alive");
    rx.await.expect("the coordinator answers")
}

/// Write a scaffold's files onto disk, exactly as the fill phase would find them.
fn write_tree(root: &std::path::Path, out: &spire_esp32::build::ScaffoldOutput) {
    for file in &out.files {
        let path = root.join(&file.path);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("the tree is creatable");
        }
        std::fs::write(&path, &file.content).expect("a scaffolded file is writable");
    }
}

/// The `ScaffoldSpec` the fill phase would have kept for this tree — the same structure
/// `project_creation::spec_from_scaffold_output` builds, since the permission a refill has is exactly the
/// one a fill had.
fn scaffold_spec(out: &spire_esp32::build::ScaffoldOutput) -> ScaffoldSpec {
    ScaffoldSpec {
        structural_files: out
            .files
            .iter()
            .filter(|file| file.structural)
            .map(|file| file.path.clone())
            .collect(),
        fill_roots: out.fill_roots.clone(),
        dependency_sections: out.dependency_sections.clone(),
        platform_targets: out.platform_targets.clone(),
        build_system: "ESP-IDF".to_string(),
        files: out.files.clone(),
        structure: out.structure,
        embedded: out.embedded,
        design_warning: None,
        records_warning: None,
    }
}

/// **The mistake a live fill made**: the two peers a `spawn` takes, handed over in the wrong order.
///
/// It is a gap that names `main/main.cpp:NN` and nothing else — the structure a refill exists for, and the
/// exact one a headless recreate of the SEN66 reader came back with. The design states `touch` sends to
/// `view` then `sampler`, so the scaffold writes them in that order and a swap is the tree disagreeing
/// with its own design.
fn swap_two_peers(main: &str) -> String {
    main.replace(
        "tskNO_AFFINITY, view, sampler);",
        "tskNO_AFFINITY, sampler, view);",
    )
}

/// The design the tree carries, as this door resolves it.
fn design() -> ApplicationSpec {
    parse_spec(examples::PM25_METER).expect("the worked example parses")
}

/// **The tree a person ships**: the scaffold's own wiring, every bus the board states closed by the
/// scaffold itself, and the two drivers taken from the library rather than left for a fill.
///
/// It is the tree every other test in this file does *not* use. Theirs keeps `stub` drivers, so
/// `main_wiring_complete` is false and `main/main.cpp` is the fill's to write — the *unfinished* half.
/// This one is finished, so the scaffold locks its entry point, and the one file a wiring gap can be
/// written in is structural: the population a refill used to refuse.
fn finished_application() -> (ApplicationSpec, ScaffoldOutput) {
    let mut spec = design();
    for unit in &mut spec.units {
        if unit.id == "sps30" || unit.id == "sht20" {
            unit.source = Some(UnitSource::Existing);
        }
    }
    // What `board_compat::check` answers for this design on an M5Stack Core S3: both drivers are on
    // `grove.a`, so the bus is opened once and both handles come from it.
    let wire = |signal: &str, pin: &str| PinSignal {
        signal: signal.to_string(),
        pin: pin.to_string(),
    };
    let report = BoardReport {
        board: "m5stack-core-s3".to_string(),
        resolved: true,
        note: None,
        problems: Vec::new(),
        wiring: vec![
            ResourceWiring {
                resource: "sps30".to_string(),
                roles: vec!["sensing.particulate".to_string()],
                via: "library".to_string(),
                bus: "grove.a".to_string(),
                pins: "sda=GPIO1, scl=GPIO2".to_string(),
                signals: vec![wire("sda", "GPIO1"), wire("scl", "GPIO2")],
                address: "0x69".to_string(),
            },
            ResourceWiring {
                resource: "sht20".to_string(),
                roles: vec!["sensing.temperature".to_string()],
                via: "library".to_string(),
                bus: "grove.a".to_string(),
                pins: "sda=GPIO1, scl=GPIO2".to_string(),
                signals: vec![wire("sda", "GPIO1"), wire("scl", "GPIO2")],
                address: "0x40".to_string(),
            },
        ],
    };
    let out = application_scaffold_with_board(
        "pm25-meter",
        &[],
        "../sensors",
        Some(&spec),
        Some(&report),
    )
    .expect("the finished application scaffolds");
    (spec, out)
}

/// The finished fixture written to disk, in a directory named after the project so the store and the
/// door key it the way the wizard does.
fn finished_tree() -> (
    tempfile::TempDir,
    std::path::PathBuf,
    ApplicationSpec,
    ScaffoldOutput,
) {
    let (spec, out) = finished_application();
    let tmp = tempfile::tempdir().expect("a temp dir");
    let root = tmp.path().join("pm25-meter");
    std::fs::create_dir_all(&root).expect("the project root is creatable");
    write_tree(&root, &out);
    assert!(
        out.files
            .iter()
            .any(|file| file.path == "main/main.cpp" && file.structural),
        "the fixture is the finished tree: the scaffold locked its own entry point"
    );
    (tmp, root, spec, out)
}

/// Store the composition and the scaffold the tree was written from — the two facts a refill reads, and
/// the reason a `createProject` that scaffolds keeps both.
async fn remember_the_tree(
    graph: &mpsc::Sender<MemoryGraphMessage>,
    project: &str,
    spec: &ApplicationSpec,
    scaffold: &ScaffoldSpec,
) {
    let anchor =
        store_composition_graph(graph, project, spec, &composition_graph::decompose(spec)).await;
    assert!(
        anchor.is_some(),
        "the composition is stored under the anchor"
    );
    let stored = store_scaffold_spec(graph, project, scaffold).await;
    assert!(
        stored.is_some(),
        "the scaffold is stored beside the composition it describes"
    );
}

/// What the door is asked, structured as the UI sends it.
///
/// `settle: false` skips the manifest pass and `repair: false` asks for a plain build rather than the
/// repair loop — so the only model turn this run can spend is the refill's, which is what makes "one
/// round is one turn" an assertion about the refill rather than about the harness.
fn request(root: &std::path::Path, project: &str) -> serde_json::Value {
    serde_json::json!({
        "rootDir": root.to_string_lossy(),
        "projectName": project,
        "settle": false,
        "repair": false,
    })
}

/// What the sheet asks its **check**, structured as the bridge sends it: the tree, the name its decision is
/// filed under, the design it is holding, and — when it wants the repair — `refill: true`.
///
/// `refill` is left **out** for `None` rather than sent as `false`: absent is the door's default (a check
/// that writes nothing), and a request that says nothing is the request every other caller makes.
fn verify_request(
    root: &std::path::Path,
    project: &str,
    spec: &ApplicationSpec,
    refill: Option<bool>,
) -> serde_json::Value {
    let mut params = serde_json::json!({
        "rootDir": root.to_string_lossy(),
        "projectName": project,
        "application": serde_json::to_value(spec).expect("the design is serializable"),
    });
    if let Some(refill) = refill {
        params["refill"] = serde_json::json!(refill);
    }
    params
}

/// **A gap that names a file is repaired, and the gate opens.**
///
/// The tree is the scaffold's own output with one mistake a fill really made — two peers handed to a
/// `spawn` in the wrong order — so the gate refuses it, and the refusal is the *only* thing that names
/// `main/main.cpp:NN`. That is what the refill reads: the model is handed that file, the tree's
/// `fill_roots` decide whether it may be written, and the rewritten tree is asked the same question
/// again. Every leg here is production code except the model's text.
#[tokio::test]
async fn a_gap_that_names_a_file_is_repaired_and_the_gate_opens() {
    let spec = design();
    let out = application_scaffold("pm25-meter", &[], "../sensors", Some(&spec))
        .expect("the worked example scaffolds an application");
    let tmp = tempfile::tempdir().expect("a temp dir");
    // The directory is the project's name, so the store and the door are keyed the same way the wizard
    // keys them (`<location>/<name>`).
    let root = tmp.path().join("pm25-meter");
    std::fs::create_dir_all(&root).expect("the project root is creatable");
    write_tree(&root, &out);

    // The wiring the scaffold wrote, and the same file with one `spawn`'s peers swapped. The answer the
    // model is scripted to give is the scaffold's own file back, and not one other byte changed.
    let main_path = root.join("main/main.cpp");
    let designed = std::fs::read_to_string(&main_path).expect("main.cpp is written");
    let broken = swap_two_peers(&designed);
    assert_ne!(
        broken, designed,
        "the scaffold writes `touch`'s peers in the design's order:\n{designed}"
    );
    std::fs::write(&main_path, &broken).expect("the tree is the test's to break");

    // The scaffold left `main/` writable — a `stub` driver's constructor is the fill's to write, so the
    // file is not structural — which is why this gap names a file a model may rewrite at all.
    assert!(
        !scaffold_spec(&out)
            .structural_files
            .contains(&"main/main.cpp".to_string()),
        "a placeholder-free-but-stub tree keeps `main/` the fill's"
    );

    let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let url = fake_llm_logging(vec![format!("```cpp\n{designed}\n```")], log.clone());
    let graph_system = ActorSystem::new();
    let graph = memory_graph(&graph_system, &tmp.path().join("graph")).await;
    remember_the_tree(&graph, "pm25-meter", &spec, &scaffold_spec(&out)).await;

    let coord = app(&url, graph).await;
    let answer = call(
        &coord,
        "createProject/BuildComposition",
        request(&root, "pm25-meter"),
    )
    .await;

    // The composition's own verdict: the argument list agrees with the design again, so nothing about
    // the tree is left to refuse, and the run went on to **build** — which is the next leg, and the one
    // that answers `build` here because this harness has no tool router behind it.
    let gaps = answer["gaps"].as_array().expect("gaps is always a list");
    assert!(
        !gaps.iter().any(|gap| gap
            .as_str()
            .unwrap_or_default()
            .starts_with("main/main.cpp:")),
        "the file the model repaired is no longer a gap: {answer}"
    );
    assert_eq!(
        answer["phase"],
        serde_json::json!("build"),
        "the gate opened, so the run went on to the leg after it: {answer}"
    );

    // The file the gap named is the file that was rewritten — byte for byte what the model answered,
    // after the fill's own normalizer.
    let written = std::fs::read_to_string(&main_path).expect("main.cpp is still there");
    assert_eq!(
        written, designed,
        "the rewrite was applied as the fill would apply it: {answer}"
    );

    // And the answer says what the round did, in the fields a caller already decodes.
    let refill = &answer["refill"];
    assert_eq!(refill["rounds"], serde_json::json!(1), "{answer}");
    assert_eq!(refill["gapsBefore"], serde_json::json!(1), "{answer}");
    assert_eq!(refill["gapsAfter"], serde_json::json!(0), "{answer}");
    assert_eq!(
        refill["rewritten"],
        serde_json::json!(["main/main.cpp"]),
        "one gap, one file, one rewrite: {answer}"
    );
    assert_eq!(
        refill["reverted"],
        serde_json::json!([]),
        "nothing was rolled back: {answer}"
    );
    assert_eq!(
        refill["refused"],
        serde_json::json!([]),
        "the answer parsed and changed the file: {answer}"
    );
    assert_eq!(
        refill["unrepaired"],
        serde_json::json!([]),
        "every gap named a file the tree lets a model write: {answer}"
    );

    // **What the model was asked**, which is the other half of the leg: the refusal's own sentence, and
    // the wiring the scaffold wrote for that file as the reference to put back. One round, one turn.
    let requests = log.lock().expect("the log is not poisoned");
    assert_eq!(
        requests.len(),
        1,
        "one round is one model turn: {requests:#?}"
    );
    let asked = &requests[0];
    assert!(
        asked.contains("File: main/main.cpp"),
        "the prompt asks about the file the gap names: {asked}"
    );
    assert!(
        asked.contains("passes (`sampler`, `view`)"),
        "and carries the gap's own sentence, not a paraphrase of it: {asked}"
    );
    assert!(
        asked.contains("What the scaffold wrote for this file"),
        "the scaffold's wiring is offered as the agreement to restore: {asked}"
    );
}

/// **A tree nobody kept a scaffold for is refused, not rebuilt.**
///
/// The permission model is the stored `ScaffoldSpec`, so a project whose scaffold was never stored has
/// nothing that says what a model may write. The gaps come back, the tree is left exactly as it was
/// found, and the answer carries no `refill` — a round report is a report of rounds, and there were none.
#[tokio::test]
async fn a_gap_is_not_repaired_when_no_scaffold_is_stored() {
    let spec = design();
    let out = application_scaffold("pm25-meter", &[], "../sensors", Some(&spec))
        .expect("the worked example scaffolds an application");
    let tmp = tempfile::tempdir().expect("a temp dir");
    let root = tmp.path().join("pm25-meter");
    std::fs::create_dir_all(&root).expect("the project root is creatable");
    write_tree(&root, &out);
    let main_path = root.join("main/main.cpp");
    let broken = swap_two_peers(&std::fs::read_to_string(&main_path).expect("main.cpp is written"));
    std::fs::write(&main_path, &broken).expect("the tree is the test's to break");

    // The composition is stored — so a missing design is not what refuses this — and the scaffold is
    // not. The model is scripted to answer nonsense, which it must never be asked for.
    let url = fake_llm(vec!["int not_the_wiring = 1;\n".to_string()]);
    let graph_system = ActorSystem::new();
    let graph = memory_graph(&graph_system, &tmp.path().join("graph")).await;
    store_composition_graph(
        &graph,
        "pm25-meter",
        &spec,
        &composition_graph::decompose(&spec),
    )
    .await
    .expect("the composition is stored under the anchor");

    let coord = app(&url, graph).await;
    let answer = call(
        &coord,
        "createProject/BuildComposition",
        request(&root, "pm25-meter"),
    )
    .await;

    assert_eq!(
        answer["phase"],
        serde_json::json!("composition"),
        "the gap stands, so the refusal does: {answer}"
    );
    let gaps = answer["gaps"].as_array().expect("gaps is always a list");
    assert_eq!(
        gaps.len(),
        1,
        "the tree disagrees with its design about one thing only: {answer}"
    );
    assert!(
        gaps[0]
            .as_str()
            .unwrap_or_default()
            .starts_with("main/main.cpp:"),
        "and the refusal names the file it is about: {answer}"
    );
    assert!(
        answer.get("refill").is_none(),
        "no scaffold means no permission means no round: {answer}"
    );
    assert_eq!(
        std::fs::read_to_string(&main_path).expect("main.cpp is still there"),
        broken,
        "nothing was written: {answer}"
    );
}
/// **The other mistake a fill really makes**: a bus declared and never opened.
///
/// `sht20` is a driver on `grove.a` in the worked example, so `sht20::BusHandle` is a type the build has
/// and a value-initialised one is a device that reads nothing — `unopened_bus_seams`' sentence, and a gap
/// that names the same file as [`swap_two_peers`] from an entirely separate check.
fn unopened_seam(main: &str) -> String {
    main.replace(
        "constexpr const char* kTag = \"pm25-meter\";\n}  // namespace",
        "constexpr const char* kTag = \"pm25-meter\";\n\
         // The bus this application's drivers are on.\n\
         sht20::BusHandle i2c_bus{};\n\
         }  // namespace",
    )
}

/// **The answer a model gives when it cannot repair a call**: instead of putting the peers back in the
/// design's order, it removes the `spawn` that was wrong, and the file it returns parses.
///
/// This is the gap after the lock is gone but before anything reads the answer: the normalizer walks the
/// scaffold's own calls, so a call that is *not there* is not its to put back — and a tree missing one
/// `spawn` compiles, starts, and runs one unit fewer than its design.
fn without_a_spawn(main: &str) -> String {
    let kept: Vec<&str> = main
        .lines()
        .filter(|line| !(line.contains("scheduler.spawn<") && line.contains("touch::")))
        .collect();
    format!("{}\n", kept.join("\n"))
}

/// **A finished tree's wiring gap is repaired**, which is the population this phase exists for.
///
/// The tree is the one a person ships: the scaffold transcribed every `spawn` and opened every bus
/// itself, so `main_wiring_complete` is true and `main/main.cpp` is a `structural_file` — the file a
/// fill may never write. The refill inherited that lock and therefore refused the only file a wiring gap
/// can be written in. Here it is repaired, by the same loop, through the same normalizer, with the
/// scaffold's own copy of the file offered as the agreement to restore.
#[tokio::test]
async fn a_finished_tree_repairs_the_source_the_lock_kept_from_the_fill() {
    let (tmp, root, spec, out) = finished_tree();

    let main_path = root.join("main/main.cpp");
    let designed = std::fs::read_to_string(&main_path).expect("main.cpp is written");
    let broken = swap_two_peers(&designed);
    assert_ne!(
        broken, designed,
        "the scaffold writes `touch`'s peers in the design's order:\n{designed}"
    );
    std::fs::write(&main_path, &broken).expect("the tree is the test's to break");

    // The lock, as the spec states it — the same list the refill's permission is read from.
    let kept = scaffold_spec(&out);
    assert!(
        kept.structural_files.contains(&"main/main.cpp".to_string()),
        "a tree the scaffold finished locks its own entry point"
    );

    let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let url = fake_llm_logging(vec![format!("```cpp\n{designed}\n```")], log.clone());
    let graph_system = ActorSystem::new();
    let graph = memory_graph(&graph_system, &tmp.path().join("graph")).await;
    remember_the_tree(&graph, "pm25-meter", &spec, &kept).await;

    let coord = app(&url, graph).await;
    let answer = call(
        &coord,
        "createProject/BuildComposition",
        request(&root, "pm25-meter"),
    )
    .await;

    assert_eq!(
        answer["phase"],
        serde_json::json!("build"),
        "the gap cleared, so the gate opened: {answer}"
    );
    let refill = &answer["refill"];
    assert_eq!(refill["rounds"], serde_json::json!(1), "{answer}");
    assert_eq!(
        refill["rewritten"],
        serde_json::json!(["main/main.cpp"]),
        "the locked file is the file the round wrote: {answer}"
    );
    assert_eq!(refill["reverted"], serde_json::json!([]), "{answer}");
    assert_eq!(
        refill["refused"],
        serde_json::json!([]),
        "the answer kept every `spawn` and every opener: {answer}"
    );
    assert_eq!(
        std::fs::read_to_string(&main_path).expect("main.cpp is still there"),
        designed,
        "the tree is the design's wiring again: {answer}"
    );

    // One turn, about that file, with the scaffold's copy of it in the prompt.
    let requests = log.lock().expect("the log is not poisoned");
    assert_eq!(
        requests.len(),
        1,
        "one round is one model turn: {requests:#?}"
    );
    assert!(
        requests[0].contains("File: main/main.cpp"),
        "the prompt asks about the file the gap names: {}",
        requests[0]
    );
    assert!(
        requests[0].contains("What the scaffold wrote for this file"),
        "and offers the scaffold's own wiring as the agreement: {}",
        requests[0]
    );
}

/// **An answer that deletes a `spawn` is refused, and the file is left exactly as it was.**
///
/// The gap was that a unit's two peers were handed over in the wrong order; the answer removes the call
/// instead. It parses, so the syntax gate passes it, and nothing in the normalizer looks for a call that
/// is absent — so the guard compares the wiring as a set against the file as it stands and refuses the
/// write. The round reports the refusal and the tree is byte for byte the caller's.
#[tokio::test]
async fn a_round_that_drops_a_spawn_is_refused_and_the_file_left_alone() {
    let (tmp, root, spec, out) = finished_tree();

    let main_path = root.join("main/main.cpp");
    let designed = std::fs::read_to_string(&main_path).expect("main.cpp is written");
    let broken = swap_two_peers(&designed);
    std::fs::write(&main_path, &broken).expect("the tree is the test's to break");
    let tidied = without_a_spawn(&broken);
    assert_ne!(tidied, broken, "the answer removes a call:\n{broken}");

    let url = fake_llm(vec![format!("```cpp\n{tidied}\n```")]);
    let graph_system = ActorSystem::new();
    let graph = memory_graph(&graph_system, &tmp.path().join("graph")).await;
    remember_the_tree(&graph, "pm25-meter", &spec, &scaffold_spec(&out)).await;

    let coord = app(&url, graph).await;
    let answer = call(
        &coord,
        "createProject/BuildComposition",
        request(&root, "pm25-meter"),
    )
    .await;

    assert_eq!(
        answer["phase"],
        serde_json::json!("composition"),
        "the gap stands, because nothing was written: {answer}"
    );
    assert_eq!(answer["ok"], serde_json::json!(false), "{answer}");
    assert_eq!(
        answer["gaps"].as_array().map(Vec::len),
        Some(1),
        "one gap, exactly where the caller found it: {answer}"
    );

    let refill = &answer["refill"];
    assert_eq!(refill["rounds"], serde_json::json!(1), "{answer}");
    assert_eq!(
        refill["rewritten"],
        serde_json::json!([]),
        "a refused answer is not a change: {answer}"
    );
    assert_eq!(
        refill["reverted"],
        serde_json::json!([]),
        "nothing was written, so there is nothing to put back: {answer}"
    );
    let refused = refill["refused"]
        .as_array()
        .expect("refused is always a list");
    assert_eq!(refused.len(), 1, "{answer}");
    assert_eq!(
        refused[0]["path"],
        serde_json::json!("main/main.cpp"),
        "{answer}"
    );
    let reason = refused[0]["reason"].as_str().unwrap_or_default();
    assert!(
        reason.contains("scheduler.spawn<messages::"),
        "the refusal names the unit that went missing: {answer}"
    );

    assert_eq!(
        std::fs::read_to_string(&main_path).expect("main.cpp is still there"),
        broken,
        "the tree is exactly what the caller handed in: {answer}"
    );
}

/// **An answer that replaces the board's opener is refused too** — the other half of the wiring the lock
/// was protecting.
///
/// Both handles came from `main/board.hpp`, which is the board's answer for this part; the answer points
/// one of them at the other's opener, so the application would read one device twice and the other never.
/// The code's structure says nothing about it — a `board::open_…` still returns a handle — so, like a deleted
/// `spawn`, only the comparison sees it.
#[tokio::test]
async fn a_round_that_moves_the_boards_opener_is_refused_and_the_file_left_alone() {
    let (tmp, root, spec, out) = finished_tree();

    let main_path = root.join("main/main.cpp");
    let designed = std::fs::read_to_string(&main_path).expect("main.cpp is written");
    let broken = swap_two_peers(&designed);
    std::fs::write(&main_path, &broken).expect("the tree is the test's to break");
    let moved = broken.replace("board::open_sps30()", "board::open_sht20()");
    assert_ne!(
        moved, broken,
        "the opened handle is in the file the test broke:\n{broken}"
    );

    let url = fake_llm(vec![format!("```cpp\n{moved}\n```")]);
    let graph_system = ActorSystem::new();
    let graph = memory_graph(&graph_system, &tmp.path().join("graph")).await;
    remember_the_tree(&graph, "pm25-meter", &spec, &scaffold_spec(&out)).await;

    let coord = app(&url, graph).await;
    let answer = call(
        &coord,
        "createProject/BuildComposition",
        request(&root, "pm25-meter"),
    )
    .await;

    assert_eq!(
        answer["phase"],
        serde_json::json!("composition"),
        "the gap stands, because nothing was written: {answer}"
    );
    let refill = &answer["refill"];
    assert_eq!(refill["rounds"], serde_json::json!(1), "{answer}");
    assert_eq!(
        refill["rewritten"],
        serde_json::json!([]),
        "a refused answer is not a change: {answer}"
    );
    let refused = refill["refused"]
        .as_array()
        .expect("refused is always a list");
    assert_eq!(refused.len(), 1, "{answer}");
    let reason = refused[0]["reason"].as_str().unwrap_or_default();
    assert!(
        reason.contains("board::open_sps30()"),
        "the refusal names the opener that was replaced: {answer}"
    );

    assert_eq!(
        std::fs::read_to_string(&main_path).expect("main.cpp is still there"),
        broken,
        "the tree is exactly what the caller handed in: {answer}"
    );
}

/// **A round that does not clear the gap is put back, byte for byte.**
///
/// Only a round that leaves strictly fewer gaps is kept — the rule every model write in a build loop here
/// follows — and a loop that kept a non-improving round would be one that could walk a tree downhill a
/// round at a time. The gap here is the one a rewrite has no answer for: a bus handle `board.hpp` never
/// opens, so [`spire_esp32::build::idf_projects::prepare_filled_source`] cannot reconcile it the way it
/// reconciles a `spawn` whose arguments were swapped. The model tidies the handle's *name* and leaves the
/// bus unopened: the file changed, the gap did not, so the bytes go back — `reverted` names the file,
/// `rewritten` does not, and the refusal describes the tree the caller is actually holding.
#[tokio::test]
async fn a_round_that_does_not_clear_the_gap_is_put_back() {
    let spec = design();
    let out = application_scaffold("pm25-meter", &[], "../sensors", Some(&spec))
        .expect("the worked example scaffolds an application");
    let tmp = tempfile::tempdir().expect("a temp dir");
    let root = tmp.path().join("pm25-meter");
    std::fs::create_dir_all(&root).expect("the project root is creatable");
    write_tree(&root, &out);

    let main_path = root.join("main/main.cpp");
    let designed = std::fs::read_to_string(&main_path).expect("main.cpp is written");
    let broken = unopened_seam(&designed);
    assert_ne!(
        broken, designed,
        "the seam is in the file this test broke:\n{designed}"
    );
    std::fs::write(&main_path, &broken).expect("the tree is the test's to break");

    // A real answer, and a useless one: it parses, it differs from the file, and the bus is still the
    // zero-initialised placeholder — only its identifier moved.
    let attempt = broken.replace(
        "sht20::BusHandle i2c_bus{};",
        "sht20::BusHandle i2c_handle{};",
    );
    assert_ne!(attempt, broken, "the model's answer changes the file");
    let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let url = fake_llm_logging(vec![format!("```cpp\n{attempt}\n```")], log.clone());
    let graph_system = ActorSystem::new();
    let graph = memory_graph(&graph_system, &tmp.path().join("graph")).await;
    remember_the_tree(&graph, "pm25-meter", &spec, &scaffold_spec(&out)).await;

    let coord = app(&url, graph).await;
    let answer = call(
        &coord,
        "createProject/BuildComposition",
        request(&root, "pm25-meter"),
    )
    .await;

    // The refusal stands, and it is about the file as it is on disk now.
    assert_eq!(
        answer["phase"],
        serde_json::json!("composition"),
        "the gap did not fall, so the gate did not open: {answer}"
    );
    assert_eq!(answer["ok"], serde_json::json!(false), "{answer}");
    let gaps = answer["gaps"].as_array().expect("gaps is always a list");
    assert_eq!(
        gaps.len(),
        1,
        "one gap, and the put-back left it exactly where it was: {answer}"
    );
    let gap = gaps[0].as_str().unwrap_or_default();
    assert!(
        gap.starts_with("main/main.cpp:"),
        "the refusal names the file it is about: {answer}"
    );
    assert!(
        gap.contains("`i2c_bus`"),
        "and the handle that is back on disk, not the one the model renamed it to: {answer}"
    );

    // **What the round did**, which is the whole subject: a write, a re-read, and a put-back.
    let refill = &answer["refill"];
    assert_eq!(refill["rounds"], serde_json::json!(1), "{answer}");
    assert_eq!(refill["gapsBefore"], serde_json::json!(1), "{answer}");
    assert_eq!(
        refill["gapsAfter"],
        serde_json::json!(1),
        "the model's answer left the tree where it found it: {answer}"
    );
    assert_eq!(
        refill["rewritten"],
        serde_json::json!([]),
        "a round that did not help is not a change: {answer}"
    );
    assert_eq!(
        refill["reverted"],
        serde_json::json!(["main/main.cpp"]),
        "the file it wrote is named as the one that was put back: {answer}"
    );
    assert_eq!(
        refill["refused"],
        serde_json::json!([]),
        "the answer parsed and changed the file, so nothing was refused: {answer}"
    );

    assert_eq!(
        std::fs::read_to_string(&main_path).expect("main.cpp is still there"),
        broken,
        "the tree is byte for byte what the caller handed in: {answer}"
    );
}

/// **A second round repairs what the first left behind.**
///
/// One round rewrites **every** file the gaps name, so a round is only ever short of an answer, never of a
/// file it may write: a model handed two gaps in one file can clear one and miss the other, because a
/// whole-file rewrite is not a checklist. That is what this scripts. The tree carries two independent
/// mistakes in `main/main.cpp` — the swapped peers, and the bus nobody opened — the first answer clears the
/// first and leaves the second, and the second answer clears that. `maxRounds: 2` is what lets the call
/// spend the extra turn; at the default of one it would have stopped on the gap that remained.
#[tokio::test]
async fn a_second_round_repairs_what_the_first_left() {
    let spec = design();
    let out = application_scaffold("pm25-meter", &[], "../sensors", Some(&spec))
        .expect("the worked example scaffolds an application");
    let tmp = tempfile::tempdir().expect("a temp dir");
    let root = tmp.path().join("pm25-meter");
    std::fs::create_dir_all(&root).expect("the project root is creatable");
    write_tree(&root, &out);

    let main_path = root.join("main/main.cpp");
    let designed = std::fs::read_to_string(&main_path).expect("main.cpp is written");
    // Two mistakes, from two different checks, in the one file both name.
    let broken = unopened_seam(&swap_two_peers(&designed));
    std::fs::write(&main_path, &broken).expect("the tree is the test's to break");

    // The first answer is the scaffold's wiring with the seam it could not open; the second is the
    // scaffold's own file. Both are what a model plausibly answers for the gaps it was handed.
    let first = unopened_seam(&designed);
    let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let url = fake_llm_logging(
        vec![
            format!("```cpp\n{first}\n```"),
            format!("```cpp\n{designed}\n```"),
        ],
        log.clone(),
    );
    let graph_system = ActorSystem::new();
    let graph = memory_graph(&graph_system, &tmp.path().join("graph")).await;
    remember_the_tree(&graph, "pm25-meter", &spec, &scaffold_spec(&out)).await;

    let coord = app(&url, graph).await;
    let mut params = request(&root, "pm25-meter");
    params["maxRounds"] = serde_json::json!(2);
    let answer = call(&coord, "createProject/BuildComposition", params).await;

    // Both gaps cleared, so the gate opened and the run went on to the leg after it.
    assert_eq!(
        answer["phase"],
        serde_json::json!("build"),
        "the second round cleared the last gap, so the build ran: {answer}"
    );
    let refill = &answer["refill"];
    assert_eq!(
        refill["rounds"],
        serde_json::json!(2),
        "two rounds, because the first left one gap standing: {answer}"
    );
    assert_eq!(
        refill["gapsBefore"],
        serde_json::json!(2),
        "the report counts what the loop was handed, not what the second round saw: {answer}"
    );
    assert_eq!(refill["gapsAfter"], serde_json::json!(0), "{answer}");
    assert_eq!(
        refill["rewritten"],
        serde_json::json!(["main/main.cpp"]),
        "one file, rewritten twice, left in place once: {answer}"
    );
    assert_eq!(
        refill["reverted"],
        serde_json::json!([]),
        "the first round strictly improved the tree, so it was kept: {answer}"
    );
    assert_eq!(
        std::fs::read_to_string(&main_path).expect("main.cpp is still there"),
        designed,
        "the tree ends as the scaffold wrote it: {answer}"
    );

    // **Two turns, and what the second one was told**: the gap the first round left, and not the one it
    // cleared. A loop that re-asked the same question would spend a turn on a settled answer.
    let requests = log.lock().expect("the log is not poisoned");
    assert_eq!(
        requests.len(),
        2,
        "one round is one model turn: {requests:#?}"
    );
    assert!(
        requests[0].contains("passes (`sampler`, `view`)"),
        "the first round is handed the swapped spawn: {}",
        requests[0]
    );
    assert!(
        requests[1].contains("`i2c_bus`"),
        "the second round is handed the seam the first left: {}",
        requests[1]
    );
    assert!(
        !requests[1].contains("passes (`sampler`, `view`)"),
        "and not the gap that round already cleared: {}",
        requests[1]
    );
}

/// **The check repairs a file-named gap when it is asked to.**
///
/// The sheet's order is scaffold → fill → **check** → settle the manifest → build, and the check is where a
/// fill's near-miss surfaces: it is also the first leg that knows *which file* is wrong, and a person
/// reading a line number is the only thing that could act on it. So `refill: true` runs the same rounds the
/// build door runs, and the answer says what they did — beside the same `ok`, `gaps` and `freshness` it
/// always carried, so a caller that ignores the field reads exactly what it read before.
#[tokio::test]
async fn the_check_repairs_a_named_file_when_it_is_asked_to() {
    let spec = design();
    let out = application_scaffold("pm25-meter", &[], "../sensors", Some(&spec))
        .expect("the worked example scaffolds an application");
    let tmp = tempfile::tempdir().expect("a temp dir");
    let root = tmp.path().join("pm25-meter");
    std::fs::create_dir_all(&root).expect("the project root is creatable");
    write_tree(&root, &out);

    let main_path = root.join("main/main.cpp");
    let designed = std::fs::read_to_string(&main_path).expect("main.cpp is written");
    let broken = swap_two_peers(&designed);
    std::fs::write(&main_path, &broken).expect("the tree is the test's to break");

    let url = fake_llm(vec![format!("```cpp\n{designed}\n```")]);
    let graph_system = ActorSystem::new();
    let graph = memory_graph(&graph_system, &tmp.path().join("graph")).await;
    remember_the_tree(&graph, "pm25-meter", &spec, &scaffold_spec(&out)).await;

    let coord = app(&url, graph).await;
    let answer = call(
        &coord,
        "createProject/VerifyApplication",
        verify_request(&root, "pm25-meter", &spec, Some(true)),
    )
    .await;

    // The verdict is the tree's, after the repair — not the repair's claim about itself.
    assert_eq!(answer["ok"], serde_json::json!(true), "{answer}");
    assert_eq!(
        answer["gaps"],
        serde_json::json!([]),
        "the one gap named a file, and the round cleared it: {answer}"
    );
    assert!(
        answer.get("freshness").is_some(),
        "the design-decision half of the answer is unchanged by the repair: {answer}"
    );
    assert_eq!(
        std::fs::read_to_string(&main_path).expect("main.cpp is still there"),
        designed,
        "the tree is the design's wiring again: {answer}"
    );

    let refill = &answer["refill"];
    assert_eq!(refill["rounds"], serde_json::json!(1), "{answer}");
    assert_eq!(refill["gapsBefore"], serde_json::json!(1), "{answer}");
    assert_eq!(refill["gapsAfter"], serde_json::json!(0), "{answer}");
    assert_eq!(
        refill["rewritten"],
        serde_json::json!(["main/main.cpp"]),
        "the file the gap named is the file that was written: {answer}"
    );
    assert_eq!(refill["reverted"], serde_json::json!([]), "{answer}");
}

/// **The check writes nothing when it is not asked to.**
///
/// `createProject/VerifyApplication` is documented as a check, and a check that writes without being asked
/// is one whose answer a caller can no longer compare against the tree it just named. The default is
/// therefore the old behaviour, exactly: the gaps come back, the tree is untouched, and no `refill` field
/// appears — a report of rounds that never ran would be a lie about what the call did.
#[tokio::test]
async fn the_check_writes_nothing_when_it_is_not_asked() {
    let spec = design();
    let out = application_scaffold("pm25-meter", &[], "../sensors", Some(&spec))
        .expect("the worked example scaffolds an application");
    let tmp = tempfile::tempdir().expect("a temp dir");
    let root = tmp.path().join("pm25-meter");
    std::fs::create_dir_all(&root).expect("the project root is creatable");
    write_tree(&root, &out);

    let main_path = root.join("main/main.cpp");
    let designed = std::fs::read_to_string(&main_path).expect("main.cpp is written");
    let broken = swap_two_peers(&designed);
    std::fs::write(&main_path, &broken).expect("the tree is the test's to break");

    // Scripted to answer the designed file: a model that *would* have repaired this, and must never be
    // asked. `settle: false` and `repair: false` are not this door's business — nothing here builds.
    let url = fake_llm(vec![format!("```cpp\n{designed}\n```")]);
    let graph_system = ActorSystem::new();
    let graph = memory_graph(&graph_system, &tmp.path().join("graph")).await;
    remember_the_tree(&graph, "pm25-meter", &spec, &scaffold_spec(&out)).await;

    let coord = app(&url, graph).await;
    let answer = call(
        &coord,
        "createProject/VerifyApplication",
        verify_request(&root, "pm25-meter", &spec, None),
    )
    .await;

    assert_eq!(answer["ok"], serde_json::json!(false), "{answer}");
    let gaps = answer["gaps"].as_array().expect("gaps is always a list");
    assert_eq!(gaps.len(), 1, "the gap is the caller's to act on: {answer}");
    assert!(
        gaps[0]
            .as_str()
            .unwrap_or_default()
            .starts_with("main/main.cpp:"),
        "and it names the file it is about: {answer}"
    );
    assert!(
        answer.get("refill").is_none(),
        "no round ran, so there is nothing to report: {answer}"
    );
    assert_eq!(
        std::fs::read_to_string(&main_path).expect("main.cpp is still there"),
        broken,
        "the tree is exactly what the caller handed in: {answer}"
    );
}
