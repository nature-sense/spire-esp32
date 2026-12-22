// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! `idf_component_audit` and `idf_component_repair`: whether a component's record can be followed,
//! and the correction where one is computable — through the real `BuildManagerActor` and a real
//! memory graph, the actors the app runs.
//!
//! A spec is a provenance record: the part its protocol is and the corpus documents it stood on.
//! `sen66` shipped citing a neighbour's `device-facts` document, so a fill that read the spec would
//! have written another device's protocol into a driver that compiled and passed its gate — nothing in
//! the build could notice, because the code agreed with the record and the *record* was wrong.
//!
//! The check is `component_provenance::provenance_problems`, which the shipped-spec test also runs, so
//! these tests are about the two ends being **wired** to it: an audit that reads what an installation
//! actually holds, and a repair that writes only what the tree and the corpus already decide.

use std::path::Path;

use spire_core::actors::{Actor, MemoryGraphMessage};
use spire_core::subsystems::graph::memory_graph::MemoryGraphActor;
use spire_esp32::actors::{BuildManagerActor, BuildManagerMessage};
use spire_esp32::build::edit_history;
use spire_esp32::build::idf_projects::{component_kind_line, ComponentKind};
use spire_esp32::subsystems::project::component_persist;
use spire_esp32::subsystems::project::component_provenance::{
    drop_unfollowable_facts, provenance_problems, stale_projections,
};
use spire_esp32::subsystems::project::component_spec::{
    self, ComponentDevice, ComponentSource, ComponentSpec, FactRef,
};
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

/// A library the add accepts: its `CMakeLists.txt` carries the marker, which is the add's first
/// check.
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

/// The add that starts every test: a VEML7700 driver, the part whose own document this build ships.
fn add_args(root: &str) -> serde_json::Value {
    serde_json::json!({
        "root": root,
        "name": "veml7700",
        "kind": "driver",
        "bus": "i2c",
        "part": "veml7700",
        "address": "0x10",
        "roles": ["sensing.light"],
        "description": "Read ambient light from the VEML7700.",
        "invariants": ["Returns a 16-bit raw count."]
    })
}

/// The problems an audit reported for `name`, as the sentences the check wrote.
fn problems_of(audited: &serde_json::Value, name: &str) -> Vec<String> {
    let components = audited["components"].as_array().expect("a components list");
    let found = components
        .iter()
        .find(|c| c["component"] == name)
        .unwrap_or_else(|| panic!("{name} is not in the report: {audited}"));
    found["problems"]
        .as_array()
        .expect("a problems list")
        .iter()
        .map(|p| p.as_str().expect("a sentence").to_string())
        .collect()
}

#[tokio::test]
async fn a_fresh_add_audits_as_a_driver_with_no_document_of_its_own() {
    let library_dir = scratch_library();
    let root = library_dir.path().to_string_lossy().to_string();
    let graph = fresh_graph(library_dir.path()).await;
    let (bm, bm_rx) = mpsc::channel(64);
    let _bm = BuildManagerActor::new(graph.clone()).spawn(bm_rx);
    let added = call(&bm, "idf_add_component", add_args(&root)).await;
    assert!(added.get("error").is_none(), "the add succeeds: {added}");

    let audited = call(
        &bm,
        "idf_component_audit",
        serde_json::json!({ "root": root, "name": "veml7700" }),
    )
    .await;
    assert!(audited.get("error").is_none(), "the audit runs: {audited}");
    assert_eq!(audited["audited"], 1, "one component was named: {audited}");

    // The add states the device and the prose but no facts, so the record names nothing the protocol
    // could have come from. That is the audit's finding, not a missing component: the spec was read
    // from the graph, which is where the add stored it.
    let components = audited["components"].as_array().unwrap();
    assert_eq!(components[0]["origin"], "graph");
    let problems = problems_of(&audited, "veml7700");
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(
        problems[0].contains("records no device-facts document of its own"),
        "{problems:?}"
    );

    // Reading is all it did: nothing was written back.
    let library = edit_history::library_name(&root);
    let spec = component_persist::load_component_spec(&graph, &library, "veml7700")
        .await
        .unwrap()
        .expect("stored");
    assert!(
        spec.facts.is_empty(),
        "an audit must not repair what it reports"
    );
}

/// **An audit reads the graph, not the file.** A `SPIRE.component.yaml` beside a component the graph
/// holds no spec for is the projection of a record this graph does not have — left by a flow that wrote
/// where no store was open — so the audit answers `implied` with nothing wrong, and leaves the bytes
/// exactly as they are. The copy is imported once by the first store, not audited here.
#[tokio::test]
async fn an_audit_reads_the_graph_and_not_a_copy_the_graph_does_not_hold() {
    let library_dir = scratch_library();
    let root = library_dir.path().to_string_lossy().to_string();

    // The historical bug, planted where only a record could carry it: the spec beside the component
    // stands on `sht20.md`, another part's document, and the graph holds nothing for this library.
    std::fs::create_dir_all(library_dir.path().join("components/veml7700")).unwrap();
    std::fs::write(
        library_dir
            .path()
            .join("components/veml7700/CMakeLists.txt"),
        format!("{}\n", component_kind_line(ComponentKind::Driver)),
    )
    .unwrap();
    let copy = library_dir
        .path()
        .join("components/veml7700/SPIRE.component.yaml");
    let planted = "\
name: veml7700
kind: driver
device:
  part: veml7700
  bus: i2c
facts:
- corpus: device-facts
  source: sht20.md
";
    std::fs::write(&copy, planted).unwrap();

    let graph = fresh_graph(library_dir.path()).await;
    let (bm, bm_rx) = mpsc::channel(64);
    let _bm = BuildManagerActor::new(graph).spawn(bm_rx);

    let audited = call(
        &bm,
        "idf_component_audit",
        serde_json::json!({ "root": root, "name": "veml7700" }),
    )
    .await;
    let components = audited["components"].as_array().unwrap();
    assert_eq!(
        components[0]["origin"], "implied",
        "the graph holds no spec for it, and the file is not an origin: {audited}"
    );
    assert_eq!(
        problems_of(&audited, "veml7700"),
        Vec::<String>::new(),
        "nobody has described it, which is not a record that cannot be followed"
    );

    // The whole-library walk names it too, and answers in directory order so a report reads as a diff.
    let all = call(
        &bm,
        "idf_component_audit",
        serde_json::json!({ "root": root }),
    )
    .await;
    let names: Vec<&str> = all["components"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["component"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["veml7700"], "{all}");
    assert_eq!(all["problems"], 0, "{all}");

    // Reading is all it did, to the tree as well as the store: the copy is still the person's bytes.
    assert_eq!(
        std::fs::read_to_string(&copy).unwrap(),
        planted,
        "an audit must not rewrite the projection of a record it does not hold"
    );
}

#[tokio::test]
async fn a_repair_records_the_parts_own_document_and_keeps_the_door() {
    let library_dir = scratch_library();
    let root = library_dir.path().to_string_lossy().to_string();
    let graph = fresh_graph(library_dir.path()).await;
    let (bm, bm_rx) = mpsc::channel(64);
    let _bm = BuildManagerActor::new(graph.clone()).spawn(bm_rx);
    let added = call(&bm, "idf_add_component", add_args(&root)).await;
    assert!(added.get("error").is_none(), "the add succeeds: {added}");
    let library = edit_history::library_name(&root);

    // A fill that kept the record and left it with nothing the protocol could have come from, through
    // the `filled` door — which a correction must not re-decide.
    let mut spec = component_persist::load_component_spec(&graph, &library, "veml7700")
        .await
        .unwrap()
        .expect("stored");
    assert!(spec.facts.is_empty(), "the add states no facts");
    // What the fill said, which is what the door is recorded against: an unchanged spec is ratified
    // rather than re-decided, so the door only moves when the record does.
    spec.description = "Read ambient light from the VEML7700 as a raw 16-bit count.".to_string();
    component_persist::store_component_spec(&graph, &library, &spec)
        .await
        .unwrap();
    component_persist::decide_component_spec(&graph, &library, &spec, ComponentSource::Filled)
        .await
        .unwrap();
    // …and renders the record beside the component, which is what `idf_component_edit` does after
    // every fill: a graph spec with a stale copy would be the drift a repair now reports.
    component_persist::write_component_spec_file(library_dir.path(), "veml7700", &spec)
        .expect("the copy the fill renders");

    let audited = call(
        &bm,
        "idf_component_audit",
        serde_json::json!({ "root": root, "name": "veml7700" }),
    )
    .await;
    let problems = problems_of(&audited, "veml7700");
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(
        problems[0].contains("records no device-facts document of its own"),
        "{problems:?}"
    );

    let repaired = call(
        &bm,
        "idf_component_repair",
        serde_json::json!({ "root": root, "name": "veml7700" }),
    )
    .await;
    assert!(
        repaired.get("error").is_none(),
        "the repair runs: {repaired}"
    );
    assert_eq!(repaired["repaired"], 1, "{repaired}");
    assert_eq!(repaired["refused"], 0, "{repaired}");
    assert_eq!(repaired["clean"], 0, "{repaired}");
    let outcome = &repaired["components"][0];
    assert_eq!(outcome["component"], "veml7700");
    assert_eq!(outcome["outcome"], "repaired");
    assert_eq!(
        outcome["source"], "filled",
        "a repair corrects a record; it does not decide a new one"
    );
    assert_eq!(outcome["facts"][0]["corpus"], "device-facts");
    assert_eq!(outcome["facts"][0]["source"], "veml7700.md");
    assert_eq!(
        outcome["problems"][0], problems[0],
        "the repair reports what the audit found, in the same words"
    );

    // The store, the rendered copy and the door all agree afterwards.
    let spec = component_persist::load_component_spec(&graph, &library, "veml7700")
        .await
        .unwrap()
        .expect("stored");
    assert_eq!(spec.facts.len(), 1);
    assert_eq!(spec.facts[0].source, "veml7700.md");
    let record = component_persist::load_component_record(&graph, &library, "veml7700")
        .await
        .unwrap()
        .expect("recorded");
    assert_eq!(record.decision.source, ComponentSource::Filled);
    let yaml = std::fs::read_to_string(
        library_dir
            .path()
            .join("components/veml7700/SPIRE.component.yaml"),
    )
    .unwrap();
    assert!(yaml.contains("source: veml7700.md"), "{yaml}");
    // Prose the author wrote is left exactly as it was.
    assert!(
        yaml.contains("Read ambient light from the VEML7700 as a raw 16-bit count."),
        "a repair is not a revision: {yaml}"
    );

    // A second run has nothing to correct — which is what makes the repair safe to repeat.
    let again = call(
        &bm,
        "idf_component_repair",
        serde_json::json!({ "root": root, "name": "veml7700" }),
    )
    .await;
    assert_eq!(again["clean"], 1, "{again}");
    assert_eq!(again["repaired"], 0, "{again}");
    let audited = call(
        &bm,
        "idf_component_audit",
        serde_json::json!({ "root": root, "name": "veml7700" }),
    )
    .await;
    assert_eq!(audited["problems"], 0, "{audited}");
}

/// **The first store imports the copy once, and the repair then records the part's own document.** The
/// motivating bug, exactly as it shipped: a driver whose `SPIRE.component.yaml` stands on the
/// neighbour's document, with no store to read — an installation carried forward from a version that
/// wrote where no graph was open. The copy is imported by the first store that needs a record, once;
/// the fact the store refuses (another part's page) is dropped rather than taking the prose, device and
/// roles with it; and from then on the file is a projection, which the repair rewrites from the graph.
#[tokio::test]
async fn the_first_store_imports_a_copy_once_and_the_repair_records_the_parts_own_document() {
    let library_dir = scratch_library();
    let root = library_dir.path().to_string_lossy().to_string();

    let component = library_dir.path().join("components/veml7700");
    std::fs::create_dir_all(&component).unwrap();
    std::fs::write(
        component.join("CMakeLists.txt"),
        format!("{}\n", component_kind_line(ComponentKind::Driver)),
    )
    .unwrap();
    std::fs::write(
        component.join("SPIRE.component.yaml"),
        "\
name: veml7700
kind: driver
description: 'Read ambient light from the VEML7700.'
device:
  part: veml7700
  bus: i2c
facts:
- corpus: device-facts
  source: sht20.md
",
    )
    .unwrap();

    let graph = fresh_graph(library_dir.path()).await;
    let (bm, bm_rx) = mpsc::channel(64);
    let _bm = BuildManagerActor::new(graph.clone()).spawn(bm_rx);

    // A repair has nothing to correct yet: the record is the graph's, and the graph holds none.
    let refused = call(
        &bm,
        "idf_component_repair",
        serde_json::json!({ "root": root, "name": "veml7700" }),
    )
    .await;
    assert_eq!(refused["refused"], 1, "{refused}");
    assert!(
        refused["components"][0]["reason"]
            .as_str()
            .unwrap()
            .contains("has no stored spec"),
        "{refused}"
    );

    // The first store — a revision, here — imports the copy once: the author's prose and device are
    // taken as they stand, and the neighbour's page is dropped because the store refuses it.
    let revised = call(
        &bm,
        "idf_component_spec",
        serde_json::json!({
            "root": root,
            "name": "veml7700",
            "description": "Read ambient light from the VEML7700."
        }),
    )
    .await;
    assert!(revised.get("error").is_none(), "{revised}");
    let library = edit_history::library_name(&root);
    let spec = component_persist::load_component_spec(&graph, &library, "veml7700")
        .await
        .unwrap()
        .expect("stored");
    assert_eq!(
        spec.device.as_ref().map(|d| d.part.as_str()),
        Some("veml7700"),
        "the copy's device came across in the import: {spec:?}"
    );
    assert!(
        spec.facts.is_empty(),
        "the neighbour's document is dropped, not imported: {:?}",
        spec.facts
    );

    // Now the record exists and says something it cannot follow: a driver records no document of its
    // own. That is the audit's finding — about the record, in the graph.
    let audited = call(
        &bm,
        "idf_component_audit",
        serde_json::json!({ "root": root, "name": "veml7700" }),
    )
    .await;
    assert_eq!(audited["components"][0]["origin"], "graph", "{audited}");
    let problems = problems_of(&audited, "veml7700");
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(
        problems[0].contains("records no device-facts document of its own"),
        "{problems:?}"
    );

    // The repair records the part's own page and re-renders the copy from the graph: the neighbour is
    // gone from the file because the file is what the graph says, and the prose is kept because the
    // import brought it into the record.
    let repaired = call(
        &bm,
        "idf_component_repair",
        serde_json::json!({ "root": root, "name": "veml7700" }),
    )
    .await;
    assert!(repaired.get("error").is_none(), "{repaired}");
    assert_eq!(repaired["repaired"], 1, "{repaired}");
    assert_eq!(
        repaired["components"][0]["repair"], "facts",
        "the document the driver lacks is the correction: {repaired}"
    );
    let yaml = std::fs::read_to_string(component.join("SPIRE.component.yaml")).unwrap();
    assert!(yaml.contains("source: veml7700.md"), "{yaml}");
    assert!(!yaml.contains("sht20.md"), "{yaml}");
    assert!(
        yaml.contains("Read ambient light from the VEML7700."),
        "the prose is not the repair's to change: {yaml}"
    );

    // The record is one record again — in the graph, and in the file the graph renders.
    let again = call(
        &bm,
        "idf_component_repair",
        serde_json::json!({ "root": root, "name": "veml7700" }),
    )
    .await;
    assert_eq!(again["clean"], 1, "{again}");
    let audited = call(
        &bm,
        "idf_component_audit",
        serde_json::json!({ "root": root, "name": "veml7700" }),
    )
    .await;
    assert_eq!(audited["problems"], 0, "{audited}");
}

#[tokio::test]
async fn a_repair_of_a_part_the_corpus_does_not_document_refuses_and_writes_nothing() {
    let library_dir = scratch_library();
    let root = library_dir.path().to_string_lossy().to_string();
    let graph = fresh_graph(library_dir.path()).await;
    let (bm, bm_rx) = mpsc::channel(64);
    let _bm = BuildManagerActor::new(graph.clone()).spawn(bm_rx);
    let added = call(&bm, "idf_add_component", add_args(&root)).await;
    assert!(added.get("error").is_none(), "the add succeeds: {added}");
    let library = edit_history::library_name(&root);

    // A part with no shipped page: there is nothing of its own to record, and inventing one would be
    // the very record the repair exists to keep honest.
    let mut spec = component_persist::load_component_spec(&graph, &library, "veml7700")
        .await
        .unwrap()
        .expect("stored");
    spec.device.as_mut().unwrap().part = "acme1".to_string();
    component_persist::store_component_spec(&graph, &library, &spec)
        .await
        .unwrap();
    // The copy is re-rendered with it, so the fixture is one record written twice rather than two
    // records that disagree — this test is about the missing document, not about drift.
    component_persist::write_component_spec_file(library_dir.path(), "veml7700", &spec)
        .expect("the copy the revision renders");

    let refused = call(
        &bm,
        "idf_component_repair",
        serde_json::json!({ "root": root, "name": "veml7700" }),
    )
    .await;
    assert_eq!(refused["repaired"], 0, "{refused}");
    assert_eq!(refused["refused"], 1, "{refused}");
    let outcome = &refused["components"][0];
    assert_eq!(outcome["outcome"], "refused");
    let reason = outcome["reason"].as_str().expect("a reason");
    assert!(
        reason.contains("ships no 'acme1.md'"),
        "the refusal names the missing page: {reason}"
    );
    assert_eq!(
        outcome["facts"].as_array().map(Vec::len),
        Some(0),
        "a refusal records nothing"
    );

    // Nothing moved: the stored spec is still the one that was refused.
    let spec = component_persist::load_component_spec(&graph, &library, "veml7700")
        .await
        .unwrap()
        .expect("stored");
    assert_eq!(spec.device.as_ref().unwrap().part, "acme1");
    assert!(spec.facts.is_empty());
}

/// The record a kept fill reads, and the documents a fill merges into it: `sen66` cited a neighbour's
/// `device-facts` page, and the part's own page is what retrieval supplies — keyed by part.
fn veml7700_spec(facts: Vec<(&str, &str)>) -> ComponentSpec {
    ComponentSpec {
        name: "veml7700".to_string(),
        kind: ComponentKind::Driver,
        description: "Read ambient light from the VEML7700.".to_string(),
        invariants: vec!["Returns a 16-bit raw count.".to_string()],
        device: Some(ComponentDevice {
            part: "veml7700".to_string(),
            bus: "i2c".to_string(),
            address: Some("0x10".to_string()),
        }),
        provides: vec!["sensing.light".to_string()],
        facts: facts
            .into_iter()
            .map(|(corpus, source)| FactRef {
                corpus: corpus.to_string(),
                source: source.to_string(),
            })
            .collect(),
        kconfig: Vec::new(),
        seam: None,
        host_test_requires: Vec::new(),
    }
}

/// **A kept fill drops the fact it cannot follow, and keeps everything else.**
///
/// The record a fill reads is the one thing in the app that can be wrong, and the store refuses a
/// `device-facts` fact that is another part's document. Merging one in and handing the spec to the
/// store made the decision vanish: `success: true`, the old record still in place, and the next fill
/// reading the same lie. The fill is a write, so it drops what it cannot follow — and only that.
#[test]
fn a_kept_fill_drops_the_fact_it_cannot_follow_and_keeps_the_rest() {
    let mut spec = veml7700_spec(vec![("device-facts", "sht20.md")]);
    assert!(
        spec.validate().is_err(),
        "the fixture is the bug: the store refuses a neighbour's page"
    );

    // Exactly what the kept path does: the documents the fill was written from, merged in.
    component_spec::merge_facts(
        &mut spec.facts,
        &[FactRef {
            corpus: "device-facts".to_string(),
            source: "veml7700.md".to_string(),
        }],
    );

    let dropped = drop_unfollowable_facts(&mut spec);
    assert_eq!(dropped.len(), 1, "{dropped:?}");
    assert!(dropped[0].contains("'sht20.md'"), "{dropped:?}");
    assert!(
        dropped[0].contains("another part's document"),
        "the sentence a person reads is the reason the fact went: {dropped:?}"
    );
    assert_eq!(spec.facts.len(), 1);
    assert_eq!(spec.facts[0].source, "veml7700.md");
    assert!(
        spec.validate().is_ok(),
        "dropping is what makes the fill's own decision storable"
    );

    // Nothing else moved: the prose, the invariant, the role, the device and the address are the
    // author's, and a fill that corrected those would be deciding a contract nobody asked for.
    assert_eq!(spec.description, "Read ambient light from the VEML7700.");
    assert_eq!(
        spec.invariants,
        vec!["Returns a 16-bit raw count.".to_string()]
    );
    assert_eq!(spec.provides, vec!["sensing.light".to_string()]);
    assert_eq!(
        spec.device.as_ref().unwrap().address.as_deref(),
        Some("0x10")
    );
}

/// **A second corpus beside the part's own page goes too** — `device-facts` is keyed by part, so a
/// precedent riding beside the driver's own page is another device's page as far as the record goes.
#[test]
fn a_kept_fill_drops_a_precedent_that_rides_beside_the_parts_own_page() {
    let mut spec = veml7700_spec(vec![
        ("device-facts", "veml7700.md"),
        ("esp-idf-lib", "examples/veml7700/README.md"),
    ]);
    let dropped = drop_unfollowable_facts(&mut spec);
    assert_eq!(dropped.len(), 1, "{dropped:?}");
    assert!(dropped[0].contains("beside 'veml7700.md'"), "{dropped:?}");
    assert_eq!(spec.facts.len(), 1);
    assert_eq!(spec.facts[0].source, "veml7700.md");
}

/// **Dropping is not inventing.** A driver with no document of its own stays unfollowable after the
/// correction, and that absence is the audit's finding and the repair's to fix — a fill that wrote a
/// page it was never given would be making up the record rather than following it.
#[test]
fn a_fill_does_not_invent_the_document_a_driver_is_missing() {
    let library_dir = scratch_library();
    let component = library_dir.path().join("components/veml7700");
    std::fs::create_dir_all(&component).unwrap();
    std::fs::write(
        component.join("CMakeLists.txt"),
        format!("{}\n", component_kind_line(ComponentKind::Driver)),
    )
    .unwrap();

    let mut spec = veml7700_spec(vec![("esp-idf-lib", "examples/veml7700/README.md")]);
    let dropped = drop_unfollowable_facts(&mut spec);
    assert!(
        dropped.is_empty(),
        "a precedent is not a device-facts fact to drop: {dropped:?}"
    );
    assert_eq!(spec.facts.len(), 1);

    let problems = provenance_problems(library_dir.path(), &spec);
    assert!(
        problems
            .iter()
            .any(|p| p.contains("records no device-facts document of its own")),
        "the record is still unfollowable, and saying so is the audit's job: {problems:?}"
    );
}

/// **A shipped component is not this library's record.** The three framework components are part of the
/// tree and of the table, so they reach every walk — and every one of those walks could write into them:
/// a repair would rewrite the template's spec, and a backfill would mint one plus a copy beside it. The
/// audit names them as `shipped` (a spec that exists anyway is the finding), the walk leaves them out of
/// its population, and asking for one by name is refused in the framework's own words.
#[tokio::test]
async fn a_shipped_component_is_named_as_shipped_and_never_written() {
    let library_dir = scratch_library();
    let root = library_dir.path().to_string_lossy().to_string();
    for (name, kind) in [
        ("actors", ComponentKind::Actor),
        ("ramen", ComponentKind::Stage),
        ("toolkit", ComponentKind::Library),
    ] {
        let dir = library_dir.path().join("components").join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("CMakeLists.txt"),
            format!("{}\n", component_kind_line(kind)),
        )
        .unwrap();
    }
    let graph = fresh_graph(library_dir.path()).await;
    let (bm, bm_rx) = mpsc::channel(64);
    let _bm = BuildManagerActor::new(graph.clone()).spawn(bm_rx);
    let library = edit_history::library_name(&root);

    // The walk names them rather than skipping them — they are part of what it looked at — and finds
    // nothing: a shipped component arrives complete.
    let audited = call(
        &bm,
        "idf_component_audit",
        serde_json::json!({ "root": root }),
    )
    .await;
    assert!(audited.get("error").is_none(), "{audited}");
    assert_eq!(audited["audited"], 3, "{audited}");
    assert_eq!(audited["problems"], 0, "{audited}");
    for component in audited["components"].as_array().unwrap() {
        assert_eq!(component["origin"], "shipped", "{audited}");
    }

    // A spec beside one anyway is a write that should not have happened, and the audit says so even
    // though nothing could read it: the finding is that it is there at all.
    let copy = library_dir
        .path()
        .join("components/toolkit/SPIRE.component.yaml");
    std::fs::write(&copy, "not even a spec\n").unwrap();
    let leftover = call(
        &bm,
        "idf_component_audit",
        serde_json::json!({ "root": root, "name": "toolkit" }),
    )
    .await;
    let problems = problems_of(&leftover, "toolkit");
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(problems[0].contains("framework"), "{problems:?}");
    std::fs::remove_file(&copy).unwrap();

    // The walk's population is the library's own components, so a clean library reports no refusal it
    // does not have — and asking for one by name is answered rather than ignored.
    let walk = call(
        &bm,
        "idf_component_repair",
        serde_json::json!({ "root": root }),
    )
    .await;
    assert!(walk.get("error").is_none(), "{walk}");
    assert_eq!(walk["refused"], 0, "{walk}");
    assert_eq!(
        walk["components"].as_array().map(Vec::len),
        Some(0),
        "the framework is not in the walk: {walk}"
    );

    let named = call(
        &bm,
        "idf_component_repair",
        serde_json::json!({ "root": root, "name": "toolkit" }),
    )
    .await;
    assert_eq!(named["refused"], 1, "{named}");
    let outcome = &named["components"][0];
    assert_eq!(outcome["outcome"], "refused");
    assert_eq!(
        outcome["problems"].as_array().map(Vec::len),
        Some(0),
        "nothing is wrong with the framework; it is simply not this library's record: {named}"
    );
    let reason = outcome["reason"].as_str().expect("a reason");
    assert!(reason.contains("components/toolkit"), "{reason}");
    assert!(reason.contains("framework"), "{reason}");

    // Refused before anything was read or written: no copy, no store.
    assert!(!copy.exists(), "a refusal writes nothing");
    assert!(
        component_persist::load_component_spec(&graph, &library, "toolkit")
            .await
            .unwrap()
            .is_none(),
        "a refusal stores nothing"
    );
}

#[tokio::test]
async fn a_repair_of_a_component_with_no_record_is_refused_and_mints_nothing() {
    let library_dir = scratch_library();
    let root = library_dir.path().to_string_lossy().to_string();
    let graph = fresh_graph(library_dir.path()).await;
    let (bm, bm_rx) = mpsc::channel(64);
    let _bm = BuildManagerActor::new(graph.clone()).spawn(bm_rx);

    // A component written by hand: a manifest that states its kind, and no spec at all.
    let ghost = library_dir.path().join("components/ghost");
    std::fs::create_dir_all(&ghost).unwrap();
    std::fs::write(
        ghost.join("CMakeLists.txt"),
        format!("{}\n", component_kind_line(ComponentKind::Driver)),
    )
    .unwrap();

    let refused = call(
        &bm,
        "idf_component_repair",
        serde_json::json!({ "root": root, "name": "ghost" }),
    )
    .await;
    assert!(
        refused.get("error").is_none(),
        "a refusal is a verdict, not a failure: {refused}"
    );
    assert_eq!(refused["refused"], 1, "{refused}");
    let outcome = &refused["components"][0];
    assert_eq!(outcome["outcome"], "refused");
    assert!(
        outcome["reason"]
            .as_str()
            .unwrap()
            .contains("has no stored spec"),
        "{outcome}"
    );

    // Filling a library's blanks is the add's business, so no spec was written — in the tree or the
    // store.
    assert!(
        !ghost.join("SPIRE.component.yaml").is_file(),
        "a repair must not mint a record"
    );
    let library = edit_history::library_name(&root);
    assert!(
        component_persist::load_component_spec(&graph, &library, "ghost")
            .await
            .unwrap()
            .is_none()
    );

    // An audit of the same tree is a different answer: nobody has described it, which is `implied`
    // rather than a finding.
    let audited = call(
        &bm,
        "idf_component_audit",
        serde_json::json!({ "root": root, "name": "ghost" }),
    )
    .await;
    assert_eq!(audited["components"][0]["origin"], "implied", "{audited}");
    assert_eq!(audited["problems"], 0, "{audited}");
}

/// **Every copy is checked against the graph, not trusted** — the graph half of Phase 4. What the add
/// writes is `render(stored)`, a hand edit is not, a copy with no record behind it is a file asserting
/// a contract the graph does not hold, and a component with neither is simply not exported yet. The
/// audit says nothing about a stale copy — it is an export to regenerate — and the one repair clears
/// it by rendering from the record.
#[tokio::test]
async fn a_copy_that_is_not_the_render_of_its_record_is_named_and_a_repair_clears_it() {
    let library_dir = scratch_library();
    let root = library_dir.path().to_string_lossy().to_string();
    let graph = fresh_graph(library_dir.path()).await;
    let (bm, bm_rx) = mpsc::channel(64);
    let _bm = BuildManagerActor::new(graph.clone()).spawn(bm_rx);
    let added = call(&bm, "idf_add_component", add_args(&root)).await;
    assert!(added.get("error").is_none(), "the add succeeds: {added}");

    let clean = stale_projections(&graph, library_dir.path())
        .await
        .expect("the check runs");
    assert!(
        clean.is_empty(),
        "the add writes the projection from the record it stored: {clean:?}"
    );

    // A copy that was edited by hand — or left behind by a renderer that has since moved on — is not
    // the file the graph renders. The check names it; it is not a finding about the record.
    let copy = library_dir
        .path()
        .join("components/veml7700/SPIRE.component.yaml");
    let text = std::fs::read_to_string(&copy).expect("the add wrote a copy");
    std::fs::write(
        &copy,
        format!("{text}\n# an edit nobody rendered from the graph\n"),
    )
    .unwrap();
    let stale = stale_projections(&graph, library_dir.path())
        .await
        .expect("the check runs");
    assert_eq!(stale.len(), 1, "{stale:?}");
    assert!(stale[0].starts_with("veml7700: "), "{stale:?}");
    assert!(
        stale[0].contains("not the file the graph renders"),
        "the sentence says the projection is stale: {stale:?}"
    );

    // The audit is about the record, and a stale copy is an export rather than a fault: none of its
    // findings names the file.
    let audited = call(
        &bm,
        "idf_component_audit",
        serde_json::json!({ "root": root, "name": "veml7700" }),
    )
    .await;
    let findings = problems_of(&audited, "veml7700");
    assert!(
        findings.iter().all(|f| !f.contains("SPIRE.component.yaml")),
        "a stale copy is an export to regenerate, not a finding about the record: {findings:?}"
    );

    // A repair is one correction per call, the record's before the copy's: the facts the add never
    // named are settled first, and every correction re-renders, so the copy is written over on the
    // way. The check is empty again.
    let facts = call(
        &bm,
        "idf_component_repair",
        serde_json::json!({ "root": root, "name": "veml7700" }),
    )
    .await;
    assert_eq!(facts["repaired"], 1, "{facts}");
    assert_eq!(facts["components"][0]["repair"], "facts", "{facts}");
    let clean = stale_projections(&graph, library_dir.path())
        .await
        .expect("the check runs");
    assert!(
        clean.is_empty(),
        "a correction re-renders the projection it settles: {clean:?}"
    );

    // The record is sound now, so a copy edited by hand is the whole of what a repair has to settle:
    // the rendered projection is written from the graph, and nothing else is touched.
    let text = std::fs::read_to_string(&copy).expect("the repair wrote a copy");
    std::fs::write(&copy, format!("{text}\n# edited again\n")).unwrap();
    let rendered = call(
        &bm,
        "idf_component_repair",
        serde_json::json!({ "root": root, "name": "veml7700" }),
    )
    .await;
    assert_eq!(rendered["repaired"], 1, "{rendered}");
    assert_eq!(rendered["components"][0]["repair"], "render", "{rendered}");
    let clean = stale_projections(&graph, library_dir.path())
        .await
        .expect("the check runs");
    assert!(clean.is_empty(), "{clean:?}");

    // A copy with no record behind it states a contract the graph does not hold — the one way a file
    // can be wrong about the authority rather than behind it, and there is nothing to render from.
    let ghost = library_dir.path().join("components/ghost");
    std::fs::create_dir_all(&ghost).unwrap();
    std::fs::write(
        ghost.join("CMakeLists.txt"),
        format!("{}\n", component_kind_line(ComponentKind::Driver)),
    )
    .unwrap();
    std::fs::write(
        ghost.join("SPIRE.component.yaml"),
        "name: ghost\nkind: driver\ndescription: Hand-written, and nothing decided it.\n",
    )
    .unwrap();
    let stale = stale_projections(&graph, library_dir.path())
        .await
        .expect("the check runs");
    assert_eq!(stale.len(), 1, "{stale:?}");
    assert!(stale[0].starts_with("ghost: "), "{stale:?}");
    assert!(stale[0].contains("does not hold"), "{stale:?}");

    // A component with neither a record nor a copy is not a stale projection: a projection nobody
    // wrote has not fallen behind.
    let quiet = library_dir.path().join("components/quiet");
    std::fs::create_dir_all(&quiet).unwrap();
    std::fs::write(
        quiet.join("CMakeLists.txt"),
        format!("{}\n", component_kind_line(ComponentKind::Driver)),
    )
    .unwrap();
    let stale = stale_projections(&graph, library_dir.path())
        .await
        .expect("the check runs");
    assert_eq!(stale.len(), 1, "only ghost is named: {stale:?}");
}

#[tokio::test]
async fn the_shipped_library_audits_clean() {
    let library_dir = scratch_library();
    let graph = fresh_graph(library_dir.path()).await;
    let (bm, bm_rx) = mpsc::channel(64);
    let _bm = BuildManagerActor::new(graph).spawn(bm_rx);

    // The vendored `idf/`, which the example and the rows table also describe: an audit of what this
    // crate ships has to come back empty, or the tree the app starts from is one a fill cannot follow.
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../idf")
        .canonicalize()
        .expect("the vendored library");
    let audited = call(
        &bm,
        "idf_component_audit",
        serde_json::json!({ "root": root.to_string_lossy() }),
    )
    .await;
    assert!(audited.get("error").is_none(), "{audited}");
    let components = audited["components"].as_array().expect("a components list");
    // Every directory the library holds a manifest for, and no more: a walk that stopped at the first
    // finding would report a clean library while the rest went unread.
    let expected = spire_esp32::subsystems::project::component_status::components_of(&root);
    assert_eq!(
        components.len(),
        expected.len(),
        "the walk read the whole library: {components:#?}"
    );
    assert!(
        expected.len() >= 15,
        "this is the shipped library, not a fixture: {} components",
        expected.len()
    );
    let findings: Vec<serde_json::Value> = components
        .iter()
        .filter(|c| !c["problems"].as_array().map(Vec::is_empty).unwrap_or(true))
        .cloned()
        .collect();
    assert!(
        findings.is_empty(),
        "the shipped library cannot be followed: {findings:#?}"
    );
    assert_eq!(audited["problems"], 0, "{audited}");

    // And nothing to repair, which is the same statement from the other end.
    let repaired = call(
        &bm,
        "idf_component_repair",
        serde_json::json!({ "root": root.to_string_lossy() }),
    )
    .await;
    assert!(repaired.get("error").is_none(), "{repaired}");
    assert_eq!(
        repaired["repaired"], 0,
        "a clean library must not be rewritten: {repaired}"
    );
}

/// **The graph is the record and the copy is its projection.** The `sd_card` structure, inverted: the
/// graph holds the add's early stub — a driver with no device and no documents — while the copy beside
/// it holds the contract some earlier write rendered from a record this graph does not have. The audit
/// reports what the *record* lacks and says nothing about the file; and the repair refuses to project a
/// record it cannot follow, because a fresh file would bless a contract nobody can trace.
#[tokio::test]
async fn a_repair_refuses_to_project_a_record_it_cannot_follow() {
    let library_dir = scratch_library();
    let root = library_dir.path().to_string_lossy().to_string();
    let copy = library_dir
        .path()
        .join("components/veml7700/SPIRE.component.yaml");
    let graph = fresh_graph(library_dir.path()).await;
    let (bm, bm_rx) = mpsc::channel(64);
    let _bm = BuildManagerActor::new(graph.clone()).spawn(bm_rx);
    let added = call(&bm, "idf_add_component", add_args(&root)).await;
    assert!(added.get("error").is_none(), "the add succeeds: {added}");
    let library = edit_history::library_name(&root);

    // The graph's record is the early stub; the copy the add rendered is left exactly as it is, so the
    // file states the prose, the device and the role that the record does not.
    let stub = ComponentSpec::new("veml7700", ComponentKind::Driver);
    component_persist::store_component_spec(&graph, &library, &stub)
        .await
        .expect("stored");
    component_persist::decide_component_spec(&graph, &library, &stub, ComponentSource::Stated)
        .await
        .expect("decided");
    let rendered = std::fs::read_to_string(&copy).expect("the copy the add rendered");
    assert!(
        rendered.contains("Read ambient light from the VEML7700."),
        "the copy states a contract the graph does not: {rendered}"
    );

    // The audit answers from the graph: the record names no device and no document, and nothing in it
    // is about the file — a copy that is not `render(graph)` is an export to regenerate, not a finding.
    let audited = call(
        &bm,
        "idf_component_audit",
        serde_json::json!({ "root": root, "name": "veml7700" }),
    )
    .await;
    let problems = problems_of(&audited, "veml7700");
    assert!(
        problems.iter().any(|p| p.contains("names no device")),
        "the record's own gap has to be reported: {problems:?}"
    );
    assert!(
        !problems.iter().any(|p| p.contains("copy")),
        "the copy beside it is not a finding: {problems:?}"
    );

    // Nothing here can correct the record — a driver with no device has no page to look up — and a
    // regenerate is not offered for a record that cannot be followed: both the record's gap and the
    // stale projection are named, and no file is written.
    let refused = call(
        &bm,
        "idf_component_repair",
        serde_json::json!({ "root": root, "name": "veml7700" }),
    )
    .await;
    assert!(refused.get("error").is_none(), "{refused}");
    assert_eq!(refused["refused"], 1, "{refused}");
    assert_eq!(refused["repaired"], 0, "{refused}");
    let outcome = &refused["components"][0];
    assert_eq!(outcome["outcome"], "refused", "{outcome}");
    let reason = outcome["reason"].as_str().expect("a reason");
    assert!(
        reason.contains("is not the file the graph renders"),
        "the stale projection is named: {reason}"
    );
    assert_eq!(
        std::fs::read_to_string(&copy).expect("the copy"),
        rendered,
        "a refusal must not render over the copy"
    );

    // The door that decides the contract is the author's, and after it the record can be followed.
    let stated = call(
        &bm,
        "idf_component_spec",
        serde_json::json!({
            "root": root,
            "name": "veml7700",
            "part": "veml7700",
            "bus": "i2c",
            "address": "0x10",
            "description": "Read ambient light from the VEML7700.",
            "roles": ["sensing.light"]
        }),
    )
    .await;
    assert!(stated.get("error").is_none(), "{stated}");
    let repaired = call(
        &bm,
        "idf_component_repair",
        serde_json::json!({ "root": root, "name": "veml7700" }),
    )
    .await;
    assert_eq!(repaired["repaired"], 1, "{repaired}");
    assert_eq!(
        repaired["components"][0]["repair"], "facts",
        "the document only the corpus can state is the correction: {repaired}"
    );
    let audited = call(
        &bm,
        "idf_component_audit",
        serde_json::json!({ "root": root, "name": "veml7700" }),
    )
    .await;
    assert_eq!(audited["problems"], 0, "{audited}");
}

/// **A copy the graph did not render is regenerated, not refused.** The graph's prose moved and the
/// render never landed, so the copy still holds the words the add stated. The record is sound and the
/// file is its export: the audit has nothing to say about the drift, and the repair writes
/// `render(graph)` over it without touching the record — which is what makes the regenerate idempotent.
#[tokio::test]
async fn a_repair_regenerates_a_copy_the_graph_did_not_render() {
    let library_dir = scratch_library();
    let root = library_dir.path().to_string_lossy().to_string();
    let copy = library_dir
        .path()
        .join("components/veml7700/SPIRE.component.yaml");
    let graph = fresh_graph(library_dir.path()).await;
    let (bm, bm_rx) = mpsc::channel(64);
    let _bm = BuildManagerActor::new(graph.clone()).spawn(bm_rx);
    let added = call(&bm, "idf_add_component", add_args(&root)).await;
    assert!(added.get("error").is_none(), "the add succeeds: {added}");
    let library = edit_history::library_name(&root);

    // The record first has to be followable, which a driver with no document of its own is not: the
    // repair records the part's page and renders the copy from the graph, as a fill leaves it.
    let factual = call(
        &bm,
        "idf_component_repair",
        serde_json::json!({ "root": root, "name": "veml7700" }),
    )
    .await;
    assert_eq!(factual["repaired"], 1, "{factual}");

    // A revision whose render never landed: the graph states new prose, the copy the old.
    let mut edited = component_persist::load_component_spec(&graph, &library, "veml7700")
        .await
        .unwrap()
        .expect("stored");
    edited.description = "Read ambient light and white level from the VEML7700.".to_string();
    component_persist::store_component_spec(&graph, &library, &edited)
        .await
        .expect("re-stored");
    let rendered = std::fs::read_to_string(&copy).expect("the copy the add rendered");
    assert!(!rendered.contains("white level"), "{rendered}");

    // The record can be followed and the file is not a record: the audit has no finding for the drift.
    let audited = call(
        &bm,
        "idf_component_audit",
        serde_json::json!({ "root": root, "name": "veml7700" }),
    )
    .await;
    assert_eq!(audited["problems"], 0, "{audited}");

    let repaired = call(
        &bm,
        "idf_component_repair",
        serde_json::json!({ "root": root, "name": "veml7700" }),
    )
    .await;
    assert!(repaired.get("error").is_none(), "{repaired}");
    assert_eq!(repaired["repaired"], 1, "{repaired}");
    assert_eq!(repaired["refused"], 0, "{repaired}");
    let outcome = &repaired["components"][0];
    assert_eq!(outcome["outcome"], "repaired", "{outcome}");
    assert_eq!(
        outcome["repair"], "render",
        "the file was not the one the graph renders: {outcome}"
    );
    assert!(
        outcome["reason"]
            .as_str()
            .expect("what was stale")
            .contains("is not the file the graph renders"),
        "{outcome}"
    );
    assert_eq!(
        outcome["source"], "stated",
        "a regenerate is not a new decision: {outcome}"
    );

    // The copy is the graph's projection now, and the graph itself did not move.
    let yaml = std::fs::read_to_string(&copy).expect("the copy");
    assert_eq!(yaml, component_spec::render_yaml(&edited), "{yaml}");
    let stored = component_persist::load_component_spec(&graph, &library, "veml7700")
        .await
        .unwrap()
        .expect("stored");
    assert_eq!(stored, edited);

    // Idempotent: a second run has nothing left to write.
    let again = call(
        &bm,
        "idf_component_repair",
        serde_json::json!({ "root": root, "name": "veml7700" }),
    )
    .await;
    assert_eq!(again["clean"], 1, "{again}");
    assert_eq!(again["repaired"], 0, "{again}");
}

/// **A repair records the decision a kept fill never landed.** The spec still reads `stub` beside a
/// kept gate — `record_undecided` on the row — because the `filled` decision that should have followed
/// the fill did not land. The check cannot report that (both halves of the record agree), so the
/// repair is the only door that settles it, and the row's two dots agree afterwards.
#[tokio::test]
async fn a_repair_decides_the_kept_fill_that_was_never_recorded() {
    let library_dir = scratch_library();
    let root = library_dir.path().to_string_lossy().to_string();
    let graph = fresh_graph(library_dir.path()).await;
    let (bm, bm_rx) = mpsc::channel(64);
    let _bm = BuildManagerActor::new(graph.clone()).spawn(bm_rx);
    let added = call(&bm, "idf_add_component", add_args(&root)).await;
    assert!(added.get("error").is_none(), "the add succeeds: {added}");
    let library = edit_history::library_name(&root);

    // What the fill left: the spec it read and rendered, decided through the add's door because the
    // fill's own decision did not land.
    let mut spec = component_persist::load_component_spec(&graph, &library, "veml7700")
        .await
        .unwrap()
        .expect("stored");
    spec.facts = vec![FactRef {
        corpus: "device-facts".to_string(),
        source: "veml7700.md".to_string(),
    }];
    component_persist::store_component_spec(&graph, &library, &spec)
        .await
        .expect("re-stored");
    component_persist::decide_component_spec(&graph, &library, &spec, ComponentSource::Stated)
        .await
        .expect("decided");
    component_persist::write_component_spec_file(library_dir.path(), "veml7700", &spec)
        .expect("the copy the fill rendered");

    // The run itself was kept — which is the half of the state the check cannot see.
    let no_files: Vec<String> = Vec::new();
    let no_caveats: Vec<String> = Vec::new();
    edit_history::record_component_edit(
        &graph,
        &edit_history::EditFacts {
            instruction: "Read ambient light from the VEML7700.",
            component: "veml7700",
            root: &root,
            success: true,
            verified: "HostOnly",
            up_to_date: false,
            files_changed: &["components/veml7700/src/veml7700.cpp".to_string()],
            files_reverted: &no_files,
            files_skipped: &no_files,
            chip_build: "not run: no chip named",
            caveats: &no_caveats,
        },
    )
    .await
    .expect("the kept run is recorded");

    // The record is followable and says one thing, so the check has no finding — the disagreement is
    // between the record and the run, which is `record_undecided`'s fact.
    let audited = call(
        &bm,
        "idf_component_audit",
        serde_json::json!({ "root": root, "name": "veml7700" }),
    )
    .await;
    assert_eq!(audited["problems"], 0, "{audited}");

    let repaired = call(
        &bm,
        "idf_component_repair",
        serde_json::json!({ "root": root, "name": "veml7700" }),
    )
    .await;
    assert!(repaired.get("error").is_none(), "{repaired}");
    assert_eq!(repaired["repaired"], 1, "{repaired}");
    let outcome = &repaired["components"][0];
    assert_eq!(outcome["outcome"], "repaired");
    assert_eq!(
        outcome["repair"], "decide",
        "the kept fill is what the record was missing: {outcome}"
    );
    assert_eq!(outcome["source"], "filled", "{outcome}");

    let record = component_persist::load_component_record(&graph, &library, "veml7700")
        .await
        .unwrap()
        .expect("recorded");
    assert_eq!(record.decision.source, ComponentSource::Filled);
    assert!(record.ratifies(&spec));

    // Nothing left to decide, and nothing left to correct.
    let again = call(
        &bm,
        "idf_component_repair",
        serde_json::json!({ "root": root, "name": "veml7700" }),
    )
    .await;
    assert_eq!(again["clean"], 1, "{again}");
}

/// **A record the catalogue has outgrown is corrected to the row, not settled with a person.** The three
/// requirement fields are what the scaffold applies — `ble`'s `CONFIG_BT_*` lines, the host seam, and the
/// flatbuffers include root its own public header reaches for — so a record that states them differently
/// describes a build nobody gets. Unlike two authored records, there is nothing here to choose: the row
/// is the build's behaviour, so the audit reports the disagreement and the repair takes the row's answer.
#[tokio::test]
async fn a_repair_takes_the_requirement_from_the_catalogue_the_build_applies() {
    let library_dir = scratch_library();
    let root = library_dir.path().to_string_lossy().to_string();
    let component = library_dir.path().join("components/ble");
    std::fs::create_dir_all(&component).unwrap();
    std::fs::write(
        component.join("CMakeLists.txt"),
        format!("{}\n", component_kind_line(ComponentKind::Library)),
    )
    .unwrap();

    let graph = fresh_graph(library_dir.path()).await;
    let (bm, bm_rx) = mpsc::channel(64);
    let _bm = BuildManagerActor::new(graph.clone()).spawn(bm_rx);
    let library = edit_history::library_name(&root);

    // A record written before the row stated its requirement — and rendered beside the component, so the
    // fixture is one record written twice and the requirement is the only thing wrong with it.
    let stale = ComponentSpec::new("ble", ComponentKind::Library);
    component_persist::store_component_spec(&graph, &library, &stale)
        .await
        .unwrap();
    component_persist::write_component_spec_file(library_dir.path(), "ble", &stale)
        .expect("the copy the add rendered");

    let audited = call(
        &bm,
        "idf_component_audit",
        serde_json::json!({ "root": root, "name": "ble" }),
    )
    .await;
    let problems = problems_of(&audited, "ble");
    assert_eq!(problems.len(), 3, "{problems:?}");
    assert!(
        problems.iter().all(|p| p.contains("catalogue's row")),
        "one sentence per requirement the build applies: {problems:?}"
    );

    let repaired = call(
        &bm,
        "idf_component_repair",
        serde_json::json!({ "root": root, "name": "ble" }),
    )
    .await;
    assert!(repaired.get("error").is_none(), "{repaired}");
    assert_eq!(repaired["repaired"], 1, "{repaired}");
    assert_eq!(repaired["refused"], 0, "{repaired}");
    let outcome = &repaired["components"][0];
    assert_eq!(outcome["outcome"], "repaired");
    assert_eq!(
        outcome["repair"], "requirements",
        "the correction is named for what it moved: {repaired}"
    );
    assert_eq!(
        outcome["problems"][0], problems[0],
        "the repair reports what the audit found, in the same words"
    );

    // The row's answer, in the graph and in the copy beside it.
    let spec = component_persist::load_component_spec(&graph, &library, "ble")
        .await
        .unwrap()
        .expect("stored");
    assert_eq!(
        spec.kconfig,
        vec![
            "CONFIG_BT_ENABLED=y".to_string(),
            "CONFIG_BT_NIMBLE_ENABLED=y".to_string()
        ]
    );
    assert_eq!(
        spec.host_test_requires,
        vec!["flatbuffers/include".to_string()]
    );
    assert!(spec.seam.is_some(), "the row's seam comes with it");
    let yaml = std::fs::read_to_string(component.join("SPIRE.component.yaml")).unwrap();
    assert!(yaml.contains("CONFIG_BT_NIMBLE_ENABLED=y"), "{yaml}");
    assert!(yaml.contains("flatbuffers/include"), "{yaml}");

    // And the finding it was made for is gone: a correction leaves the record followable, not less wrong.
    let again = call(
        &bm,
        "idf_component_audit",
        serde_json::json!({ "root": root, "name": "ble" }),
    )
    .await;
    assert_eq!(again["problems"], 0, "{again}");
}

/// **A correction made for another reason leaves no stale projection behind.** The graph's record
/// predates its catalogue row, and the copy beside it states something else again — an invariant the
/// graph never had. The requirement is corrected to the row and the copy is re-rendered from the
/// graph in the same write, so what the file says afterwards is the record and nothing else: the
/// hand-edited invariant is a projection that has been overwritten, not a record that was adopted.
#[tokio::test]
async fn a_requirements_correction_rerenders_a_copy_the_graph_did_not_write() {
    let library_dir = scratch_library();
    let root = library_dir.path().to_string_lossy().to_string();
    let component = library_dir.path().join("components/ble");
    std::fs::create_dir_all(&component).unwrap();
    std::fs::write(
        component.join("CMakeLists.txt"),
        format!("{}\n", component_kind_line(ComponentKind::Library)),
    )
    .unwrap();

    let graph = fresh_graph(library_dir.path()).await;
    let (bm, bm_rx) = mpsc::channel(64);
    let _bm = BuildManagerActor::new(graph.clone()).spawn(bm_rx);
    let library = edit_history::library_name(&root);

    // The record is silent about all three requirement fields, and the copy beside it states an
    // invariant nothing in the graph does.
    let stored = ComponentSpec::new("ble", ComponentKind::Library);
    component_persist::store_component_spec(&graph, &library, &stored)
        .await
        .unwrap();
    let mut copy = stored.clone();
    copy.invariants = vec!["it owns no radio, no pins and no board facts".to_string()];
    component_persist::write_component_spec_file(library_dir.path(), "ble", &copy)
        .expect("the copy the author wrote");

    let repaired = call(
        &bm,
        "idf_component_repair",
        serde_json::json!({ "root": root, "name": "ble" }),
    )
    .await;
    assert_eq!(repaired["repaired"], 1, "{repaired}");
    let outcome = &repaired["components"][0];
    assert_eq!(outcome["outcome"], "repaired", "{outcome}");
    assert_eq!(
        outcome["repair"], "requirements",
        "the catalogue's three fields are the correction: {repaired}"
    );

    // The record holds the row's requirements and none of the copy's words.
    let spec = component_persist::load_component_spec(&graph, &library, "ble")
        .await
        .unwrap()
        .expect("stored");
    assert_eq!(
        spec.kconfig,
        vec![
            "CONFIG_BT_ENABLED=y".to_string(),
            "CONFIG_BT_NIMBLE_ENABLED=y".to_string()
        ]
    );
    assert!(
        spec.invariants.is_empty(),
        "a repair corrects a record; it does not take the copy's contract: {spec:?}"
    );

    // And the copy is the graph's projection again, not the words the author left in it.
    let yaml = std::fs::read_to_string(component.join("SPIRE.component.yaml")).unwrap();
    assert!(yaml.contains("CONFIG_BT_NIMBLE_ENABLED=y"), "{yaml}");
    assert!(!yaml.contains("it owns no radio"), "{yaml}");
    assert_eq!(yaml, component_spec::render_yaml(&spec), "{yaml}");

    let again = call(
        &bm,
        "idf_component_audit",
        serde_json::json!({ "root": root, "name": "ble" }),
    )
    .await;
    assert_eq!(again["problems"], 0, "{again}");
    let clean = call(
        &bm,
        "idf_component_repair",
        serde_json::json!({ "root": root, "name": "ble" }),
    )
    .await;
    assert_eq!(clean["clean"], 1, "{clean}");
}
