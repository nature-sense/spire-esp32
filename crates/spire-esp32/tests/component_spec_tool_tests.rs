// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! The `idf_component_spec` tool: revising a component's contract after the add, through the real
//! `BuildManagerActor` and a real memory graph — the actors the app runs.
//!
//! `idf_component_edit` writes only the code, so an invariant, a role or a device the add stated
//! wrong had no door until this one. The kind and the name cannot move here (a new name orphans the
//! directory, a new kind needs a different skeleton); everything else a spec states is replaced
//! field by field, validated exactly as an add is, and re-decided **under the door the spec already
//! came through** — revising the prose of a filled component is not un-filling it.
//!
//! Three tests at the other end of the same record: the seed the add stores, and what a seed that
//! lands in the wrong graph costs (one backfill — the copy beside the component carries the rest);
//! then the read a scaffold makes of those records, and the gate in front of that read that decides
//! *whose* records they are.

use std::path::Path;

use spire_core::actors::{Actor, MemoryGraphMessage};
use spire_core::subsystems::graph::memory_graph::MemoryGraphActor;
use spire_esp32::actors::{BuildManagerActor, BuildManagerMessage};
use spire_esp32::build::edit_history;
use spire_esp32::subsystems::project::component_persist;
use spire_esp32::subsystems::project::component_spec::ComponentSource;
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

/// The add that starts every test: a VEML7700 driver whose stated invariant the fill is about to
/// discover is wrong.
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

#[tokio::test]
async fn a_revision_replaces_the_stated_fields_and_keeps_the_adds_source() {
    let library_dir = scratch_library();
    let root = library_dir.path().to_string_lossy().to_string();
    let graph = fresh_graph(library_dir.path()).await;
    let (bm, bm_rx) = mpsc::channel(64);
    let _bm = BuildManagerActor::new(graph.clone()).spawn(bm_rx);

    let added = call(&bm, "idf_add_component", add_args(&root)).await;
    assert!(added.get("error").is_none(), "the add succeeds: {added}");
    assert!(added.get("files").and_then(|v| v.as_array()).is_some());

    let revised = call(
        &bm,
        "idf_component_spec",
        serde_json::json!({
            "root": root,
            "name": "veml7700",
            "description": "Read ambient light in lux and return it.",
            "invariants": ["Returns lux, not a raw count."],
            "roles": ["sensing.light"]
        }),
    )
    .await;
    assert!(
        revised.get("error").is_none(),
        "the revision succeeds: {revised}"
    );
    assert_eq!(revised["component"], "veml7700");
    assert_eq!(revised["source"], "stated", "the add's door is preserved");
    assert_eq!(revised["changed"], true);

    // The stored spec is what the caller stated, field for field.
    let library = edit_history::library_name(&root);
    let spec = component_persist::load_component_spec(&graph, &library, "veml7700")
        .await
        .unwrap()
        .expect("stored");
    assert_eq!(spec.description, "Read ambient light in lux and return it.");
    assert_eq!(spec.invariants, vec!["Returns lux, not a raw count."]);
    assert_eq!(spec.provides, vec!["sensing.light"]);
    // The device was not stated, so it is kept from the add.
    assert_eq!(spec.device.as_ref().unwrap().part, "veml7700");

    // The record still says `stated`, versioned forward rather than re-stated.
    let record = component_persist::load_component_record(&graph, &library, "veml7700")
        .await
        .unwrap()
        .expect("recorded");
    assert_eq!(record.decision.source, ComponentSource::Stated);

    // The rendered copy on the tree changed with it.
    let yaml = std::fs::read_to_string(
        library_dir
            .path()
            .join("components/veml7700/SPIRE.component.yaml"),
    )
    .unwrap();
    assert!(yaml.contains("Returns lux, not a raw count."), "{yaml}");
}

#[tokio::test]
async fn a_revision_of_a_filled_component_stays_filled() {
    let library_dir = scratch_library();
    let root = library_dir.path().to_string_lossy().to_string();
    let graph = fresh_graph(library_dir.path()).await;
    let (bm, bm_rx) = mpsc::channel(64);
    let _bm = BuildManagerActor::new(graph.clone()).spawn(bm_rx);

    let added = call(&bm, "idf_add_component", add_args(&root)).await;
    assert!(added.get("error").is_none(), "{added}");

    // A kept fill records its spec as `Filled`. Revising its prose is not un-filling it.
    let library = edit_history::library_name(&root);
    let mut spec = component_persist::load_component_spec(&graph, &library, "veml7700")
        .await
        .unwrap()
        .expect("stored");
    spec.description = "Read ambient light in lux (filled).".to_string();
    component_persist::store_component_spec(&graph, &library, &spec)
        .await
        .unwrap();
    component_persist::decide_component_spec(&graph, &library, &spec, ComponentSource::Filled)
        .await
        .unwrap();

    let revised = call(
        &bm,
        "idf_component_spec",
        serde_json::json!({
            "root": root,
            "name": "veml7700",
            "invariants": ["Returns lux, never a raw count."]
        }),
    )
    .await;
    assert!(revised.get("error").is_none(), "{revised}");
    assert_eq!(
        revised["source"], "filled",
        "revising a filled component must not demote it to a stub"
    );
}

#[tokio::test]
async fn a_revision_replaces_the_facts_and_an_empty_list_clears_them() {
    let library_dir = scratch_library();
    let root = library_dir.path().to_string_lossy().to_string();
    let graph = fresh_graph(library_dir.path()).await;
    let (bm, bm_rx) = mpsc::channel(64);
    let _bm = BuildManagerActor::new(graph.clone()).spawn(bm_rx);

    let added = call(&bm, "idf_add_component", add_args(&root)).await;
    assert!(added.get("error").is_none(), "the add succeeds: {added}");

    // The stale provenance is replaced by the datasheet the protocol was actually written from.
    let revised = call(
        &bm,
        "idf_component_spec",
        serde_json::json!({
            "root": root,
            "name": "veml7700",
            "facts": [{ "corpus": "device-facts", "source": "veml7700.md" }]
        }),
    )
    .await;
    assert!(
        revised.get("error").is_none(),
        "the revision succeeds: {revised}"
    );

    let library = edit_history::library_name(&root);
    let spec = component_persist::load_component_spec(&graph, &library, "veml7700")
        .await
        .unwrap()
        .expect("stored");
    assert_eq!(spec.facts.len(), 1);
    assert_eq!(spec.facts[0].corpus, "device-facts");
    assert_eq!(spec.facts[0].source, "veml7700.md");
    // The role and the device are untouched by a facts-only revision.
    assert_eq!(spec.provides, vec!["sensing.light"]);
    assert_eq!(spec.device.as_ref().unwrap().part, "veml7700");

    // An empty list clears them — provenance is a statement, not an accumulating log.
    let cleared = call(
        &bm,
        "idf_component_spec",
        serde_json::json!({ "root": root, "name": "veml7700", "facts": [] }),
    )
    .await;
    assert!(cleared.get("error").is_none(), "{cleared}");
    let spec = component_persist::load_component_spec(&graph, &library, "veml7700")
        .await
        .unwrap()
        .expect("stored");
    assert!(spec.facts.is_empty(), "an empty list clears the facts");
}

#[tokio::test]
async fn a_revision_that_records_another_parts_device_fact_is_refused_and_changes_nothing() {
    let library_dir = scratch_library();
    let root = library_dir.path().to_string_lossy().to_string();
    let graph = fresh_graph(library_dir.path()).await;
    let (bm, bm_rx) = mpsc::channel(64);
    let _bm = BuildManagerActor::new(graph.clone()).spawn(bm_rx);

    let added = call(&bm, "idf_add_component", add_args(&root)).await;
    assert!(added.get("error").is_none(), "{added}");

    // device-facts is keyed by part: a neighbour's document is another device's protocol.
    let refused = call(
        &bm,
        "idf_component_spec",
        serde_json::json!({
            "root": root,
            "name": "veml7700",
            "facts": [{ "corpus": "device-facts", "source": "sht20.md" }]
        }),
    )
    .await;
    assert!(
        refused.get("error").is_some(),
        "another part's document is refused: {refused}"
    );

    // Nothing moved: the stored spec still has the facts the add left it with (none).
    let library = edit_history::library_name(&root);
    let spec = component_persist::load_component_spec(&graph, &library, "veml7700")
        .await
        .unwrap()
        .expect("stored");
    assert!(spec.facts.is_empty(), "a refused revision changes nothing");
}

#[tokio::test]
async fn a_revision_that_names_an_unknown_role_is_refused_and_changes_nothing() {
    let library_dir = scratch_library();
    let root = library_dir.path().to_string_lossy().to_string();
    let graph = fresh_graph(library_dir.path()).await;
    let (bm, bm_rx) = mpsc::channel(64);
    let _bm = BuildManagerActor::new(graph.clone()).spawn(bm_rx);

    let added = call(&bm, "idf_add_component", add_args(&root)).await;
    assert!(added.get("error").is_none(), "{added}");

    let refused = call(
        &bm,
        "idf_component_spec",
        serde_json::json!({"root": root, "name": "veml7700", "roles": ["sensing.bogus"]}),
    )
    .await;
    assert!(
        refused.get("error").is_some(),
        "an unknown role is refused: {refused}"
    );

    // Nothing moved: the stored spec still provides the role the add stated.
    let library = edit_history::library_name(&root);
    let spec = component_persist::load_component_spec(&graph, &library, "veml7700")
        .await
        .unwrap()
        .expect("stored");
    assert_eq!(spec.provides, vec!["sensing.light"]);
}

/// **The add's seed is a note, not the contract.**
///
/// `idf_add_component` stores the spec it was given through the graph it holds — the project graph —
/// while a library's records are read from the library's own store. When those are two different
/// graphs the seed lands where nothing looks, and what saves the contract is that the same call also
/// renders the spec beside the component (`SPIRE.component.yaml`), which the backfill imports once
/// (`imported_component_spec`). So the cost of a misrouted seed is one backfill, and the prose,
/// the roles and the device arrive in full. That is the claim the architecture doc makes for leaving
/// that write where it is, and this is it checked rather than asserted in prose.
#[tokio::test]
async fn an_add_seeded_into_another_graph_costs_a_backfill_and_not_the_prose() {
    let library_dir = scratch_library();
    let root = library_dir.path().to_string_lossy().to_string();
    let library = edit_history::library_name(&root);

    // The graph the add holds — the project's…
    let project_graph = fresh_graph(library_dir.path()).await;
    let (bm, bm_rx) = mpsc::channel(64);
    let _bm = BuildManagerActor::new(project_graph.clone()).spawn(bm_rx);
    // …and the store the library's reads use, over the same tree and a graph of its own.
    let library_graph = fresh_graph(&library_dir.path().join(".spire").join("data")).await;

    let added = call(&bm, "idf_add_component", add_args(&root)).await;
    assert!(added.get("error").is_none(), "the add succeeds: {added}");

    // The seed is a real write, into the graph the add holds…
    assert!(
        component_persist::load_component_spec(&project_graph, &library, "veml7700")
            .await
            .unwrap()
            .is_some(),
        "the add seeds the spec into the graph it holds"
    );
    // …and the store the library's record reads use holds nothing yet.
    assert!(
        component_persist::load_component_spec(&library_graph, &library, "veml7700")
            .await
            .unwrap()
            .is_none(),
        "a seed in another graph is a note no library read sees"
    );

    // The first read in the library's store is a backfill, and it imports the copy the add rendered —
    // the one time that file is read as data.
    let (backfilled, was_backfilled) = component_persist::backfill_component_spec(
        &library_graph,
        Path::new(&root),
        &library,
        "veml7700",
    )
    .await
    .expect("the tree states what the component is");
    assert!(
        was_backfilled,
        "nothing was stored there, so this read backfilled"
    );

    // Nothing the add stated was lost on the way: this is the whole contract, not just the kind.
    assert_eq!(
        backfilled.description,
        "Read ambient light from the VEML7700."
    );
    assert_eq!(backfilled.invariants, vec!["Returns a 16-bit raw count."]);
    assert_eq!(backfilled.provides, vec!["sensing.light"]);
    let device = backfilled
        .device
        .as_ref()
        .expect("the device the add stated");
    assert_eq!(device.part, "veml7700");
    assert_eq!(device.bus, "i2c");
    assert_eq!(device.address.as_deref(), Some("0x10"));

    // …and the row reads `stub` again rather than blank, which is what the add's own decision would
    // have said had it reached this store.
    let record = component_persist::load_component_record(&library_graph, &library, "veml7700")
        .await
        .unwrap()
        .expect("the backfill records what it wrote");
    assert_eq!(record.decision.source, ComponentSource::Stub);
}

/// **The read the scaffold's records come from**: every record this library states, in the tree's own
/// order, and nothing for a component that has none.
///
/// Three things are asserted together because they are one answer: `stated_component_specs` walks
/// `components/` (so a component with a directory and no record contributes nothing — a requirement
/// nobody wrote), it names the store with the **root's** basename (so another library's spec of the same
/// name is not this library's), and what comes out is exactly what `stated_requirements` then applies:
/// a component the catalogue does not describe states the build's requirement from its record, and a
/// component the catalogue does describe still answers from the row.
#[tokio::test]
async fn the_scaffolds_records_are_this_librarys_stated_specs_and_nothing_else() {
    let library_dir = scratch_library();
    let root = library_dir.path().to_string_lossy().to_string();
    let graph = fresh_graph(library_dir.path()).await;
    let (bm, bm_rx) = mpsc::channel(64);
    let _bm = BuildManagerActor::new(graph.clone()).spawn(bm_rx);
    let added = call(&bm, "idf_add_component", add_args(&root)).await;
    assert!(added.get("error").is_none(), "the add succeeds: {added}");

    // A component the catalogue has never heard of, stating all three requirements, plus a directory
    // with no record at all: the blank is *absent*, not empty.
    let library = edit_history::library_name(&root);
    let mut probe = spire_esp32::subsystems::project::component_spec::ComponentSpec::new(
        "probe",
        spire_esp32::build::idf_projects::ComponentKind::Library,
    );
    probe.kconfig = vec!["CONFIG_PROBE_ENABLED=y".to_string()];
    probe.host_test_requires = vec!["probe_extras/include".to_string()];
    component_persist::store_component_spec(&graph, &library, &probe)
        .await
        .expect("the probe's record stores");
    for name in ["probe", "ghost"] {
        let dir = library_dir.path().join("components").join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("CMakeLists.txt"),
            format!("idf_component_register(SRCS \"src/{name}.cpp\")\n"),
        )
        .unwrap();
    }

    let specs = component_persist::stated_component_specs(&graph, Path::new(&root)).await;
    let names: Vec<&str> = specs.iter().map(|spec| spec.name.as_str()).collect();
    assert_eq!(
        names,
        vec!["probe", "veml7700"],
        "the tree's own order, and no entry for a component that states nothing"
    );

    use spire_esp32::subsystems::project::component_rows::stated_requirements;
    assert_eq!(
        stated_requirements("probe", &specs).kconfig,
        vec!["CONFIG_PROBE_ENABLED=y".to_string()],
        "the record is what the scaffold applies for a component the catalogue does not describe"
    );
    assert_eq!(
        stated_requirements("probe", &specs).host_test_requires,
        vec!["probe_extras/include".to_string()]
    );
    assert!(
        stated_requirements("veml7700", &specs).kconfig.is_empty(),
        "and a component the catalogue *does* describe still answers from the row, whatever its record says"
    );

    // The same component in another library is another library's record: the namespace is the root's,
    // which is why the caller that resolves them has to hand the root the scaffold writes beside.
    let elsewhere = scratch_library();
    let probe_dir = elsewhere.path().join("components").join("probe");
    std::fs::create_dir_all(&probe_dir).unwrap();
    std::fs::write(
        probe_dir.join("CMakeLists.txt"),
        "idf_component_register()\n",
    )
    .unwrap();
    let other = component_persist::stated_component_specs(&graph, elsewhere.path()).await;
    assert!(
        other.is_empty(),
        "a library with the directory and no record of its own reads nothing: {other:?}"
    );
}

/// **The gate the scaffold asks through**, with all three facts real.
///
/// `library_component_specs` is the one door between the component store and a build file, and it
/// answers with two things: the records, and the sentence to say when it could not read one. The
/// refusals — no root, a structure that is not an application, no graph handle — are asserted
/// synchronously beside the function in `project_creation.rs`, because they need none of this. What
/// only a real store can show is the join: the same library the add wrote to, the same graph, and
/// the structure an application is scaffolded as, returning exactly what the scaffold writes — the
/// probe's `CONFIG_*` and include root through `stated_requirements`, the catalogue's answer for the
/// component the catalogue describes, and **no warning**, because nothing failed to read.
#[tokio::test]
async fn the_scaffolds_gate_hands_over_this_librarys_records_and_says_nothing_when_it_read_them() {
    use spire_core::build_types::ProjectStructure;
    use spire_esp32::subsystems::project::component_rows::stated_requirements;
    use spire_esp32::subsystems::project::ProjectCreationActor;

    let library_dir = scratch_library();
    let root = library_dir.path().to_string_lossy().to_string();
    let graph = fresh_graph(library_dir.path()).await;
    let (bm, bm_rx) = mpsc::channel(64);
    let _bm = BuildManagerActor::new(graph.clone()).spawn(bm_rx);
    let added = call(&bm, "idf_add_component", add_args(&root)).await;
    assert!(added.get("error").is_none(), "the add succeeds: {added}");

    // A component the catalogue does not describe, stating the two requirements the probe is about.
    let library = edit_history::library_name(&root);
    let mut probe = spire_esp32::subsystems::project::component_spec::ComponentSpec::new(
        "probe",
        spire_esp32::build::idf_projects::ComponentKind::Library,
    );
    probe.kconfig = vec!["CONFIG_PROBE_ENABLED=y".to_string()];
    probe.host_test_requires = vec!["probe_extras/include".to_string()];
    component_persist::store_component_spec(&graph, &library, &probe)
        .await
        .expect("the probe's record stores");
    let probe_dir = library_dir.path().join("components").join("probe");
    std::fs::create_dir_all(&probe_dir).unwrap();
    std::fs::write(
        probe_dir.join("CMakeLists.txt"),
        "idf_component_register()\n",
    )
    .unwrap();

    let (specs, warning) = ProjectCreationActor::library_component_specs(
        Some(&graph),
        Some(ProjectStructure::IdfApplication),
        Some(library_dir.path()),
    )
    .await;
    let names: Vec<&str> = specs.iter().map(|spec| spec.name.as_str()).collect();
    assert_eq!(
        names,
        vec!["probe", "veml7700"],
        "the same read, through the door the scaffold uses"
    );
    assert!(
        warning.is_none(),
        "a store that answered has nothing to say: {warning:?}"
    );
    assert_eq!(
        stated_requirements("probe", &specs).kconfig,
        vec!["CONFIG_PROBE_ENABLED=y".to_string()],
        "the record reaches the build file as the requirement it states"
    );
    assert_eq!(
        stated_requirements("probe", &specs).host_test_requires,
        vec!["probe_extras/include".to_string()]
    );
    assert!(
        stated_requirements("veml7700", &specs).kconfig.is_empty(),
        "and the catalogue still answers for the component it describes"
    );

    // **A root with no components is not a warning.** The gate is asked, the tree has nothing to
    // read, and the answer is empty and quiet — the absence every scaffold had before records
    // existed. Only a read that *failed* is said.
    let (none, warning) = ProjectCreationActor::library_component_specs(
        Some(&graph),
        Some(ProjectStructure::IdfApplication),
        Some(Path::new("/nonexistent/library")),
    )
    .await;
    assert!(none.is_empty(), "no tree, no components: {none:?}");
    assert!(
        warning.is_none(),
        "and no read was attempted, so there is nothing to report: {warning:?}"
    );
}

/// **A store that cannot answer is named, not swallowed.**
///
/// The read fails open on purpose — the scaffold writes what the catalogue states and goes on, because
/// a store's hiccup must not be a project nobody can create — but the components whose records it could
/// not read are the one silence worth ending: a requirement a person wrote is absent from their build.
/// So they are named, and the sentence is the core's, shown verbatim by the wizard beside
/// `design_warning`.
///
/// A graph channel with no actor behind it is how that state is reached honestly: the store exists and
/// cannot answer, every query fails, and nothing else in this read can fail for that reason.
#[tokio::test]
async fn a_store_that_cannot_answer_is_named_in_the_warning_the_scaffold_carries() {
    use spire_core::build_types::ProjectStructure;
    use spire_esp32::subsystems::project::ProjectCreationActor;

    let library_dir = scratch_library();
    // Two components on disk, so the sentence has to name every one it lost, in the tree's own order.
    for name in ["probe", "veml7700"] {
        let dir = library_dir.path().join("components").join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("CMakeLists.txt"), "idf_component_register()\n").unwrap();
    }
    let (graph, gone) = mpsc::channel(8);
    drop(gone);

    let (specs, warning) = ProjectCreationActor::library_component_specs(
        Some(&graph),
        Some(ProjectStructure::IdfApplication),
        Some(library_dir.path()),
    )
    .await;

    assert!(
        specs.is_empty(),
        "a read that failed yields no records, not invented ones: {specs:?}"
    );
    assert_eq!(
        warning.as_deref(),
        Some(
            "no record could be read for probe, veml7700 — whatever a record there states, and the \
             catalogue does not, is not in this build"
        ),
        "the sentence names what was lost, and is the one the wizard shows verbatim"
    );
}
