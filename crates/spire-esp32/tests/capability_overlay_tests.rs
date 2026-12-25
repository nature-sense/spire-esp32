// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! **A capability name is a node in the graph** — the add path, through the door a person uses.
//!
//! `platform/validate` is where an authoring person meets the vocabulary: the board they wrote comes
//! back either accepted, or refused with the path that no name knows. This test walks a BMP280 board
//! — a real part, whose `sensing.pressure` the embedded grammar deliberately does not name — through
//! that door **three times**: refused before the addition exists, accepted once `capabilities/add`
//! has written it, and refused again when the very structure the addition stated is given an option
//! it does not list.
//!
//! Refused **first**, which is the ordering that makes the test mean anything: a grammar that already
//! carried `sensing.pressure` would satisfy the middle step alone and prove nothing.
//!
//! A test binary of its own, because the vocabulary is a **process-global** and the lib's unit tests
//! share one process — the `spire-core` precedent (`tests/capability_overlay_tests.rs` there, and
//! `docs_examples.rs:28`–`31`) is the same reason.

use serde_json::json;
use spire_core::actors::Actor;
use spire_core::subsystems::graph::memory_graph::{MemoryGraphActor, MemoryGraphMessage};
use spire_esp32::actors::platform_tools::{add_handler, static_handler, vocabulary_reply};
use spire_esp32::capability_overlay;
use tokio::sync::{mpsc, oneshot};

/// The vocabulary is a **process-global**, so the two tests in this binary take turns — the same
/// discipline `spire-core`'s own `tests/capability_overlay_tests.rs` uses.
static VOCABULARY: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Take the turn for this test, tolerantly: a poisoned lock means the other test panicked, which is
/// its failure and not this one's.
fn take_vocabulary() -> std::sync::MutexGuard<'static, ()> {
    VOCABULARY
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The board a person with a BMP280 writes: the part's own role, and nothing invented.
const BMP280_BOARD: &str = "id: env-sense\n\
                            name: Environmental sense\n\
                            os: esp-idf\n\
                            devices:\n  \
                            bmp280: { roles: [sensing.pressure], part: BMP280, bus: i2c_internal, \
                            address: \"0x76\" }\n";

/// The addition the same person makes, in the shorthand the embedded vocabulary is written in.
fn overlay() -> serde_json::Value {
    json!({ "categories": { "sensing": { "pressure": { "unit": "enum[kpa, hpa]" } } } })
}

/// A real `MemoryGraphActor` over a fresh in-memory store, so the overlay is read and written the
/// way the app does it.
async fn fresh_graph(dir: &std::path::Path) -> mpsc::Sender<MemoryGraphMessage> {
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

/// Validate `yaml` the way a person does — through the `platform/validate` tool handler.
async fn validate(yaml: &str) -> serde_json::Value {
    let handler = static_handler("platform/validate".to_string());
    handler(json!({ "yaml": yaml }))
        .await
        .expect("platform/validate replies")
}

/// Whether the `capabilities/vocabulary` envelope — the same reply a refusal echoes — carries `path`.
fn catalogue_has(path: &str) -> bool {
    vocabulary_reply()["categories"]
        .as_array()
        .expect("categories")
        .iter()
        .any(|category| {
            category["capabilities"]
                .as_array()
                .is_some_and(|names| names.iter().any(|name| name == path))
        })
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn a_board_that_needs_a_new_capability_is_refused_and_then_accepted() {
    let _turn = take_vocabulary();
    let tmp = tempfile::tempdir().expect("temp dir");
    let graph = fresh_graph(tmp.path()).await;

    // ── 1. Refused, before the addition exists ──
    let before = validate(BMP280_BOARD).await;
    assert_eq!(
        before["ok"], false,
        "the name was accepted already: {before}"
    );
    assert!(
        before["refusals"]
            .as_array()
            .expect("refusals")
            .iter()
            .any(|r| r
                .as_str()
                .unwrap_or_default()
                .contains("bmp280 (role sensing.pressure)")),
        "the refusal does not name the path a person has to add: {before}"
    );
    // The echo beside the refusal is the same catalogue the picker shows, and it must not be
    // offering the name the validator just refused — that disagreement is what a second grammar
    // looks like from the outside.
    assert!(
        !catalogue_has("sensing.pressure"),
        "the catalogue offered a name the validator refuses: {before}"
    );

    // ── 2. Added through the tool, and accepted ──
    let added = capability_overlay::add(&graph, &overlay())
        .await
        .expect("the graph accepts the addition");
    assert!(added.installed, "the addition was refused: {:?}", added.refusals);
    assert!(
        added.paths.iter().any(|path| path == "sensing.pressure"),
        "the answer does not name what it added: {:?}",
        added.paths
    );

    let after = validate(BMP280_BOARD).await;
    assert_eq!(after["ok"], true, "the installed name was refused: {after}");
    assert!(
        after["preview"]["devices"]
            .as_array()
            .expect("the writer's own input carries the device")
            .iter()
            .any(|device| device["roles"]
                .as_array()
                .is_some_and(|roles| roles.iter().any(|role| role == "sensing.pressure"))),
        "the graph would be written without the device's role: {after}"
    );
    // One tree, so the picker cannot offer what the validator refuses — and here it offers what the
    // validator accepts.
    assert!(
        catalogue_has("sensing.pressure"),
        "the catalogue does not carry the name the validator now accepts"
    );

    // ── 2b. The addition is **in the graph**, so a fresh install reads it back ──
    let stored = capability_overlay::stored(&graph)
        .await
        .expect("the graph answers");
    assert_eq!(
        stored["categories"]["sensing"]["pressure"]["unit"], "enum[kpa, hpa]",
        "the node holds the addition, not only the process: {stored}"
    );
    assert_eq!(
        capability_overlay::install(&graph).await,
        Ok(capability_overlay::Overlay::Installed),
        "a restart reads the same addition out of the graph"
    );

    // ── 3. The added structure is enforced as strictly as a shipped one ──
    // `unit` was given an `enum[kpa, hpa]`; `psi` is not an option, and a name a person added is
    // checked by the same validator, against the same shorthand, as `media.display.interface`.
    let wrong_unit = "id: env-sense\n\
                      name: Environmental sense\n\
                      os: esp-idf\n\
                      realized:\n  sensing:\n    pressure: { unit: psi }\n";
    let refused = validate(wrong_unit).await;
    assert_eq!(
        refused["ok"], false,
        "the added structure took an option it does not list: {refused}"
    );
    assert!(
        refused["refusals"]
            .as_array()
            .expect("refusals")
            .iter()
            .any(|r| r
                .as_str()
                .unwrap_or_default()
                .contains("not one of kpa, hpa")),
        "the refusal does not state the options the added structure takes: {refused}"
    );

    // Leave the process as it was found: the embedded grammar, and nothing added.
    spire_esp32::capability_vocabulary::install("").expect("restore the floor");
}

/// **A refused addition changes nothing.** `capabilities/add` is additive against the floor: a
/// retype, a property the grammar does not name, or a removal is refused whole, the refusals name
/// the path and the property, and neither the graph node nor the running vocabulary moves.
#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn a_refused_addition_leaves_the_graph_and_the_vocabulary_alone() {
    let _turn = take_vocabulary();
    let tmp = tempfile::tempdir().expect("temp dir");
    let graph = fresh_graph(tmp.path()).await;
    let add = add_handler(graph.clone());

    // `io.usb.ports` is an `int` in the embedded grammar; restating it as a string is a change of
    // structure, not an addition to it.
    let refused = add(json!({ "categories": { "io": { "usb": { "ports": "str" } } } }))
        .await
        .expect("capabilities/add replies");
    assert_eq!(refused["ok"], false, "the retype was accepted: {refused}");
    assert_eq!(refused["installed"], false);
    assert!(
        refused["refusals"]
            .to_string()
            .contains("io.usb.ports"),
        "the refusal does not name the property it refused: {refused}"
    );

    // A property the grammar never named is the other half of the same rule.
    let invented = add(json!({ "categories": { "io": { "usb": { "speed": "str" } } } }))
        .await
        .expect("capabilities/add replies");
    assert_eq!(invented["ok"], false, "the invented property was accepted: {invented}");
    assert!(
        invented["refusals"].to_string().contains("io.usb"),
        "the refusal does not name the capability: {invented}"
    );

    // Nothing was written: the store still holds no overlay node, so a fresh install reads the
    // floor and refuses nothing.
    assert_eq!(
        capability_overlay::stored(&graph).await.expect("the graph answers"),
        serde_json::Value::Null,
        "a refused addition wrote a node"
    );
    assert_eq!(
        capability_overlay::install(&graph).await,
        Ok(capability_overlay::Overlay::Absent),
        "a refused addition left something installed"
    );
}
