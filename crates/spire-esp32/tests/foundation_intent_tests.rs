// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! The authoring flows must work with **no project config at all**.
//!
//! Each intent is compiled into the binary (`platform_tools::*_intent`), not read from
//! `config/intents.json`, so these tests seed those constants into a real graph and let the real
//! router answer. It is the end-to-end half of each flow: the discipline exists
//! (`board_capture_guidance()`, `COMPONENT_CREATE_GUIDANCE`), but nothing proved that the words a
//! person types — "capture a board", "add a driver" — reach it.

use spire_core::actors::{Actor, MemoryGraphActor, MemoryGraphMessage};
use spire_esp32::actors::platform_tools::{
    application_create_intent, board_capture_intent, chip_capture_intent, component_create_intent,
};
use spire_esp32::actors::startup_phases::seed_intents;
use spire_esp32::subsystems::planning::{IntentRouterActor, IntentRouterMessage, RouteResult};
use tokio::sync::{mpsc, oneshot};

async fn spawn_graph(name: &str) -> mpsc::Sender<MemoryGraphMessage> {
    let dir = std::env::temp_dir().join(format!("spire-intent-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);

    let (tx, rx) = mpsc::channel(64);
    let _join = MemoryGraphActor::new().spawn(rx);
    let (t, r) = oneshot::channel();
    tx.send(MemoryGraphMessage::InitializeInMemory {
        data_dir: dir,
        reply_to: t,
    })
    .await
    .expect("send init");
    r.await.expect("init reply").expect("init ok");
    tx
}

/// Route one query through the real router actor and return its decision.
async fn route(graph: &mpsc::Sender<MemoryGraphMessage>, query: &str) -> RouteResult {
    let (router_tx, router_rx) = mpsc::channel(8);
    let _router = IntentRouterActor::new(graph.clone()).spawn(router_rx);

    let (t, r) = oneshot::channel();
    router_tx
        .send(IntentRouterMessage::RouteQuery {
            query: query.to_string(),
            reply_to: t,
        })
        .await
        .expect("send query");
    r.await.expect("route reply")
}

#[tokio::test]
async fn the_built_in_board_capture_intent_routes_to_chat_without_a_config_file() {
    let graph = spawn_graph("board-capture").await;

    // No `config/intents.json` anywhere: the only intent in this graph is the one in the binary.
    assert_eq!(
        seed_intents(&graph, &[board_capture_intent()])
            .await
            .expect("seed the built-in intent"),
        1
    );

    // The words a person actually types, not the intent id — the patterns are the contract.
    match route(&graph, "capture a board").await {
        RouteResult::Chat { intent_name } => assert_eq!(
            intent_name.as_deref(),
            Some("board/capture"),
            "the capture discipline is only reached when the router names the intent"
        ),
        other => panic!("expected Chat for board/capture, got {other:?}"),
    }

    // ...and the seed must not become a catch-all: unrelated conversation stays free-form.
    match route(&graph, "how do i sort a vec").await {
        RouteResult::Chat { intent_name } => assert_eq!(
            intent_name, None,
            "an unrelated query was claimed by an intent"
        ),
        other => panic!("expected free-form Chat, got {other:?}"),
    }
}

/// The four authoring doors are opened by the words a person types, and by no others.
///
/// The component flow's patterns are the widest of the four — a person who knows what they want
/// asks for "a driver" or "a library", not for "a component" — so this is where a widened door has
/// to be seen to still open exactly one door: each sentence lands in the flow that writes its
/// artifact, and conversation that names none stays free-form.
///
/// The application door is the one that has to be **narrowed** rather than widened: "new app" is
/// inside "let's take a new approach", and the router matches by substring, so that sentence is
/// asserted here to be nobody's.
#[tokio::test]
async fn every_authoring_door_opens_the_flow_that_writes_its_artifact() {
    let graph = spawn_graph("authoring-doors").await;
    assert_eq!(
        seed_intents(
            &graph,
            &[
                board_capture_intent(),
                chip_capture_intent(),
                component_create_intent(),
                application_create_intent(),
            ]
        )
        .await
        .expect("seed the built-in intents"),
        4
    );

    for (query, expected) in [
        // A capture opens on a capture's words.
        ("capture a board", "board/capture"),
        ("add a board", "board/capture"),
        ("add a chip", "chip/capture"),
        ("new chip", "chip/capture"),
        // A component opens on the kind the person already knows, with and without the article.
        ("create a component", "component/create"),
        ("add a driver for the sht20", "component/create"),
        ("add driver for the sht20", "component/create"),
        ("new driver", "component/create"),
        ("add a library", "component/create"),
        ("add library", "component/create"),
        ("new library", "component/create"),
        ("make a library", "component/create"),
        // An application opens on the words that name an application — and on the description of one,
        // because that is how a person asks for the thing they have not named yet.
        ("create an application", "application/create"),
        ("new application", "application/create"),
        (
            "make an application for the greenhouse",
            "application/create",
        ),
        (
            "I want an app that reads a PM2.5 sensor and shows it",
            "application/create",
        ),
        (
            "build a firmware app that reads a sensor",
            "application/create",
        ),
    ] {
        match route(&graph, query).await {
            RouteResult::Chat { intent_name } => assert_eq!(
                intent_name.as_deref(),
                Some(expected),
                "{query:?} did not open {expected}"
            ),
            other => panic!("expected Chat for {query:?}, got {other:?}"),
        }
    }

    // ...and the widened words are not a catch-all: anything that names no flow stays free-form,
    // where every tool is available rather than one flow's narrowed surface.
    for query in [
        "how do i sort a vec",
        "why is my build failing",
        "what does the sht20 datasheet say",
        // The application door's near-miss: this is what `"new app"` would have claimed, and it asks
        // for neither an application nor a capture.
        "let's take a new approach to the sensor wiring",
    ] {
        match route(&graph, query).await {
            RouteResult::Chat { intent_name } => {
                assert_eq!(intent_name, None, "{query:?} was claimed by a flow")
            }
            other => panic!("expected free-form Chat for {query:?}, got {other:?}"),
        }
    }
}
