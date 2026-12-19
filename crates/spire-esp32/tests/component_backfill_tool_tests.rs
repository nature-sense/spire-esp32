// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! `idf_component_backfill`: giving a component that predates the graph the spec its own tree implies
//! — through the real `BuildManagerActor` and a real memory graph, the actors the app runs.
//!
//! The prose is not written here and not asked of a model: it is `component_rows`, the table the
//! `backfill_component_specs` example reads, so these tests are about the two ends of one table — a
//! row arriving in the graph **and** beside the component, and a row that must not arrive at all.
//!
//! Three refusals matter as much as the write. A row whose directory is not here is another
//! project's; a row that disagrees with the component's own `CMakeLists.txt` is a mistake in the
//! table, not a licence to overwrite the manifest; and a component that already says what it is — in
//! the graph, or in the copy beside it — is left exactly as it was, because changing a record is
//! `idf_component_spec`'s business.

use std::path::Path;

use spire_core::actors::{Actor, MemoryGraphMessage};
use spire_core::subsystems::graph::memory_graph::MemoryGraphActor;
use spire_esp32::actors::{BuildManagerActor, BuildManagerMessage};
use spire_esp32::build::edit_history::library_name;
use spire_esp32::build::idf_projects::{component_kind_line, ComponentKind};
use spire_esp32::subsystems::project::component_persist;
use spire_esp32::subsystems::project::component_rows::{row_for, rows, spec_from_row};
use spire_esp32::subsystems::project::component_spec::{ComponentSource, ComponentSpec};
use tokio::sync::{mpsc, oneshot};

/// A real `MemoryGraphActor` over a fresh in-memory store, initialized like the app's.
async fn fresh_graph(dir: &Path) -> mpsc::Sender<MemoryGraphMessage> {
    let (tx, rx) = mpsc::channel(64);
    let _join = MemoryGraphActor::new().spawn(rx);
    let (reply, ready) = oneshot::channel();
    tx.send(MemoryGraphMessage::InitializeInMemory {
        data_dir: dir.to_path_buf(),
        reply_to: reply,
    })
    .await
    .expect("send InitializeInMemory");
    ready.await.expect("init reply").expect("init");
    tx
}

/// A library the tree describes: its `CMakeLists.txt` carries the marker, which is what makes a
/// directory a component library rather than a plain folder.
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

/// One component directory, stating its kind in its own `CMakeLists.txt` — the manifest the backfill
/// checks a row against before it writes anything.
fn add_component_dir(root: &Path, name: &str, kind: ComponentKind) {
    let dir = root.join("components").join(name);
    std::fs::create_dir_all(&dir).expect("component dir");
    std::fs::write(
        dir.join("CMakeLists.txt"),
        format!(
            "{}\nidf_component_register(SRCS \"{name}.cpp\")\n",
            component_kind_line(kind)
        ),
    )
    .expect("manifest");
}

/// One `BuildManagerMessage::CallTool` round trip.
async fn call(
    bm: &mpsc::Sender<BuildManagerMessage>,
    tool: &str,
    args: serde_json::Value,
) -> serde_json::Value {
    let (reply, rx) = oneshot::channel();
    bm.send(BuildManagerMessage::CallTool {
        tool_name: tool.to_string(),
        args,
        reply_to: reply,
    })
    .await
    .expect("send CallTool");
    rx.await.expect("CallTool reply")
}

/// What the backfill answered for `name`, when it mentioned it at all.
fn outcome_of(report: &serde_json::Value, name: &str) -> Option<(String, Option<String>)> {
    report["components"]
        .as_array()
        .expect("a components list")
        .iter()
        .find(|c| c["component"] == name)
        .map(|c| {
            (
                c["outcome"].as_str().expect("an outcome").to_string(),
                c["reason"].as_str().map(str::to_string),
            )
        })
}

/// The copy beside a component, which is the projection of the record.
fn copy_of(root: &Path, name: &str) -> std::path::PathBuf {
    root.join("components")
        .join(name)
        .join(component_persist::COMPONENT_SPEC_FILE)
}

#[tokio::test]
async fn a_backfill_writes_the_parts_row_into_the_graph_and_beside_it() {
    let library_dir = scratch_library();
    let root = library_dir.path().to_string_lossy().to_string();
    // The component the tree already has — a directory and a manifest, and nothing else: exactly a
    // component that predates the graph.
    add_component_dir(library_dir.path(), "veml7700", ComponentKind::Driver);
    let graph = fresh_graph(library_dir.path()).await;
    let (bm, bm_rx) = mpsc::channel(64);
    let _bm = BuildManagerActor::new(graph.clone()).spawn(bm_rx);

    let report = call(
        &bm,
        "idf_component_backfill",
        serde_json::json!({ "root": root }),
    )
    .await;
    assert!(report.get("error").is_none(), "the backfill runs: {report}");
    assert_eq!(report["written"], 1, "one component is here: {report}");
    assert_eq!(
        outcome_of(&report, "veml7700")
            .expect("veml7700 is in the report")
            .0,
        "written"
    );
    // Every other row belongs to a project this one is not, and is skipped rather than failed.
    assert_eq!(
        report["absent"].as_u64().expect("a count"),
        rows().len() as u64 - 1,
        "every row but one belongs elsewhere: {report}"
    );

    // The row is what was written, not a paraphrase of it: the graph holds the table's own spec.
    let row = row_for("veml7700").expect("the table knows this part");
    let stored = component_persist::load_component_spec(&graph, &library_name(&root), "veml7700")
        .await
        .expect("the graph answers")
        .expect("the spec is stored");
    assert_eq!(
        stored,
        spec_from_row(row),
        "the table's own spec is what arrived"
    );

    // And the copy beside it says the same thing, so a person opening the directory sees the record.
    let text = std::fs::read_to_string(copy_of(library_dir.path(), "veml7700"))
        .expect("the copy was written");
    assert!(text.contains("name: veml7700"), "{text}");

    // A backfilled row is a record that can be followed: the audit has nothing to say about it.
    let audited = call(
        &bm,
        "idf_component_audit",
        serde_json::json!({ "root": root, "name": "veml7700" }),
    )
    .await;
    assert_eq!(
        audited["problems"], 0,
        "the row's facts are the part's own: {audited}"
    );
}

#[tokio::test]
async fn a_second_backfill_keeps_what_the_first_wrote() {
    let library_dir = scratch_library();
    let root = library_dir.path().to_string_lossy().to_string();
    add_component_dir(library_dir.path(), "veml7700", ComponentKind::Driver);
    let graph = fresh_graph(library_dir.path()).await;
    let (bm, bm_rx) = mpsc::channel(64);
    let _bm = BuildManagerActor::new(graph.clone()).spawn(bm_rx);

    let first = call(
        &bm,
        "idf_component_backfill",
        serde_json::json!({ "root": root }),
    )
    .await;
    assert_eq!(first["written"], 1, "{first}");

    let second = call(
        &bm,
        "idf_component_backfill",
        serde_json::json!({ "root": root }),
    )
    .await;
    assert_eq!(second["written"], 0, "nothing is written twice: {second}");
    assert_eq!(second["kept"], 1, "{second}");
    assert_eq!(
        outcome_of(&second, "veml7700").expect("named").0,
        "kept",
        "the graph already holds it: {second}"
    );
}

#[tokio::test]
async fn a_copy_beside_the_component_is_not_overwritten() {
    let library_dir = scratch_library();
    let root = library_dir.path().to_string_lossy().to_string();
    add_component_dir(library_dir.path(), "veml7700", ComponentKind::Driver);
    // A person's own record, written by hand: the first edit backfills the graph from this, so a
    // backfill that replaced it would overwrite somebody's prose with the table's.
    let hand_written = "name: veml7700\nkind: driver\n\ndescription: |\n  My own words.\n";
    std::fs::write(copy_of(library_dir.path(), "veml7700"), hand_written)
        .expect("a hand-written copy");
    let graph = fresh_graph(library_dir.path()).await;
    let (bm, bm_rx) = mpsc::channel(64);
    let _bm = BuildManagerActor::new(graph.clone()).spawn(bm_rx);

    let report = call(
        &bm,
        "idf_component_backfill",
        serde_json::json!({ "root": root }),
    )
    .await;
    assert_eq!(report["written"], 0, "nothing is written: {report}");
    assert_eq!(report["kept"], 1, "{report}");
    assert_eq!(
        std::fs::read_to_string(copy_of(library_dir.path(), "veml7700")).expect("still there"),
        hand_written,
        "the copy is left exactly as it was"
    );
    assert!(
        component_persist::load_component_spec(&graph, &library_name(&root), "veml7700")
            .await
            .expect("the graph answers")
            .is_none(),
        "and nothing is stored behind it"
    );
}

#[tokio::test]
async fn a_row_that_disagrees_with_the_manifest_is_refused_and_writes_nothing() {
    let library_dir = scratch_library();
    let root = library_dir.path().to_string_lossy().to_string();
    // The table says `veml7700` is a driver; the component's own CMakeLists.txt says library. The
    // manifest decided the skeleton, so the table is what is wrong — and a wrong row must not reach
    // the graph as if it had been checked.
    add_component_dir(library_dir.path(), "veml7700", ComponentKind::Library);
    let graph = fresh_graph(library_dir.path()).await;
    let (bm, bm_rx) = mpsc::channel(64);
    let _bm = BuildManagerActor::new(graph.clone()).spawn(bm_rx);

    let report = call(
        &bm,
        "idf_component_backfill",
        serde_json::json!({ "root": root }),
    )
    .await;
    assert_eq!(report["refused"], 1, "{report}");
    let (outcome, reason) = outcome_of(&report, "veml7700").expect("named");
    assert_eq!(outcome, "refused", "{report}");
    let reason = reason.expect("a refusal says why");
    assert!(
        reason.contains("library") && reason.contains("driver"),
        "both sides of the disagreement are named: {reason}"
    );
    assert!(
        !copy_of(library_dir.path(), "veml7700").exists(),
        "a refusal writes nothing"
    );
    assert!(
        component_persist::load_component_spec(&graph, &library_name(&root), "veml7700")
            .await
            .expect("the graph answers")
            .is_none(),
        "and stores nothing"
    );
}

#[tokio::test]
async fn a_component_the_table_does_not_describe_is_left_to_the_tree() {
    let library_dir = scratch_library();
    let root = library_dir.path().to_string_lossy().to_string();
    // A component this build has no row for: the tree alone is enough for it, and the backfill is not
    // the tool that describes it.
    add_component_dir(library_dir.path(), "ghost", ComponentKind::Driver);
    let graph = fresh_graph(library_dir.path()).await;
    let (bm, bm_rx) = mpsc::channel(64);
    let _bm = BuildManagerActor::new(graph.clone()).spawn(bm_rx);

    let report = call(
        &bm,
        "idf_component_backfill",
        serde_json::json!({ "root": root }),
    )
    .await;
    assert_eq!(report["written"], 0, "there is no row to write: {report}");
    assert_eq!(report["kept"], 0, "{report}");
    assert!(
        outcome_of(&report, "ghost").is_none(),
        "a component the table does not describe is not in its report: {report}"
    );
    assert!(
        component_persist::load_component_spec(&graph, &library_name(&root), "ghost")
            .await
            .expect("the graph answers")
            .is_none(),
        "and nothing is stored for it"
    );

    // The audit agrees about what that leaves: a component nobody has described, implied from its own
    // manifest rather than reported as a finding.
    let audited = call(
        &bm,
        "idf_component_audit",
        serde_json::json!({ "root": root, "name": "ghost" }),
    )
    .await;
    let component = &audited["components"].as_array().expect("a list")[0];
    assert_eq!(component["origin"], "implied", "{audited}");
    assert_eq!(audited["problems"], 0, "{audited}");
}

/// **The table carries the framework, and the framework is not this library's to describe.**
///
/// `toolkit`, `ramen` and `actors` have rows — they are components of every library — so without a rule
/// of their own a backfill would write a spec into each shipped component and a `SPIRE.component.yaml`
/// beside it, which is a write into the template's own code, in one project, invisible to the next
/// upgrade. They are `kept` with the reason rather than refused: nothing is wrong with them, and a
/// `refused` count on every clean library would be a problem nobody has.
#[tokio::test]
async fn a_shipped_component_is_kept_and_never_written() {
    let library_dir = scratch_library();
    let root = library_dir.path().to_string_lossy().to_string();
    for (name, kind) in [
        ("actors", ComponentKind::Actor),
        ("ramen", ComponentKind::Stage),
        ("toolkit", ComponentKind::Library),
    ] {
        add_component_dir(library_dir.path(), name, kind);
    }
    let graph = fresh_graph(library_dir.path()).await;
    let (bm, bm_rx) = mpsc::channel(64);
    let _bm = BuildManagerActor::new(graph.clone()).spawn(bm_rx);

    let report = call(
        &bm,
        "idf_component_backfill",
        serde_json::json!({ "root": root }),
    )
    .await;
    assert!(report.get("error").is_none(), "{report}");
    assert_eq!(report["written"], 0, "nothing is written: {report}");
    assert_eq!(report["refused"], 0, "and nothing is refused: {report}");
    assert_eq!(report["kept"], 3, "{report}");
    for name in ["actors", "ramen", "toolkit"] {
        let (outcome, reason) = outcome_of(&report, name).expect("the row is answered");
        assert_eq!(outcome, "kept", "{report}");
        let reason = reason.expect("a kept row says why");
        assert!(reason.contains("framework"), "{reason}");
        assert!(
            !copy_of(library_dir.path(), name).exists(),
            "no copy is written into {name}"
        );
        assert!(
            component_persist::load_component_spec(&graph, &library_name(&root), name)
                .await
                .expect("the graph answers")
                .is_none(),
            "nothing is stored for {name}"
        );
    }
}
/// **A record seeded before the requirements existed heals on the next backfill** — the `ble` dead
/// end, closed at the store. A graph whose spec disagrees with the catalogue's three requirement
/// fields is corrected through the repair's one factual correction and reported `reconciled`, so the
/// finding does not stand as a triangle no door can clear. Nothing else about the record moves, and
/// the copy beside the component is re-rendered so no disagreement is left to report.
#[tokio::test]
async fn a_stale_requirement_is_reconciled_not_left_standing() {
    let library_dir = scratch_library();
    let root = library_dir.path().to_string_lossy().to_string();
    add_component_dir(library_dir.path(), "ble", ComponentKind::Library);
    let graph = fresh_graph(library_dir.path()).await;
    let library = library_name(&root);

    // The state an older write left: `ble`'s spec stored and rendered without the three requirement
    // fields the catalogue states.
    let mut stale = ComponentSpec::new("ble", ComponentKind::Library);
    stale.description = "A BLE GATT peripheral.".to_string();
    assert!(stale.kconfig.is_empty() && stale.seam.is_none());
    component_persist::store_component_spec(&graph, &library, &stale)
        .await
        .expect("the stale spec is stored");
    component_persist::decide_component_spec(&graph, &library, &stale, ComponentSource::Stated)
        .await
        .expect("the stale spec is decided");
    component_persist::write_component_spec_file(library_dir.path(), "ble", &stale)
        .expect("the stale copy is rendered");

    let (bm, bm_rx) = mpsc::channel(64);
    let _bm = BuildManagerActor::new(graph.clone()).spawn(bm_rx);
    let report = call(
        &bm,
        "idf_component_backfill",
        serde_json::json!({ "root": root }),
    )
    .await;

    assert!(report.get("error").is_none(), "the backfill runs: {report}");
    assert_eq!(report["written"], 0, "nothing new is minted: {report}");
    assert_eq!(
        report["reconciled"], 1,
        "the stale record is corrected: {report}"
    );
    let (outcome, reason) = outcome_of(&report, "ble").expect("ble is in the report");
    assert_eq!(outcome, "reconciled", "{report}");
    assert!(reason.is_some(), "a reconcile says what it did: {report}");

    // The store now states the catalogue's three fields…
    let row = row_for("ble").expect("the catalogue describes ble");
    let healed = component_persist::load_component_spec(&graph, &library, "ble")
        .await
        .expect("the graph answers")
        .expect("the spec is stored");
    assert_eq!(
        healed.kconfig,
        row.requirements
            .kconfig
            .iter()
            .map(|line| line.to_string())
            .collect::<Vec<_>>()
    );
    assert!(healed.seam.is_some(), "the seam is re-stated: {healed:?}");
    assert_eq!(
        healed.host_test_requires,
        row.requirements
            .host_test_requires
            .iter()
            .map(|root| root.to_string())
            .collect::<Vec<_>>()
    );

    // …and so does the copy beside it, so there is no disagreement left to report.
    let text = std::fs::read_to_string(copy_of(library_dir.path(), "ble")).expect("the copy");
    assert!(
        text.contains("kconfig:"),
        "the copy was re-rendered: {text}"
    );

    let audited = call(
        &bm,
        "idf_component_audit",
        serde_json::json!({ "root": root, "name": "ble" }),
    )
    .await;
    assert_eq!(
        audited["problems"], 0,
        "no finding is left standing: {audited}"
    );
}
