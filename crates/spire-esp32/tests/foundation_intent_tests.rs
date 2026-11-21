// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! `board/capture` must work with **no project config at all**.
//!
//! The intent is compiled into the binary (`platform_tools::board_capture_intent`), not read from
//! `config/intents.json`, so this seeds that constant into a real graph and lets the real router
//! answer. It is the missing end-to-end half of the capture loop: the discipline exists
//! (`BOARD_CAPTURE_GUIDANCE`), but nothing proved that typing "capture a board" reaches it.

use spire_core::actors::{Actor, MemoryGraphActor, MemoryGraphMessage};
use spire_esp32::actors::platform_tools::board_capture_intent;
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
