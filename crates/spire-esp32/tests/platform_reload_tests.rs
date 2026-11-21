// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! End-to-end test for `platforms/reload` (`platform_codec::seed_platforms`): write catalogue YAML
//! the way a capture does, seed the real graph, and prove the entry reads back — then edit it and
//! prove the re-seed **replaces** the old capability instead of accumulating it.
//!
//! The graph is the same actor the app runs, so this is the reload half of the `board/capture`
//! loop: a capture whose board does not appear in `resolved_profile` has not succeeded.

use spire_core::actors::{Actor, MemoryGraphActor, MemoryGraphMessage};
use spire_esp32::actors::platform_codec::seed_platforms;
use spire_esp32::capabilities::resolved_profile;
use tokio::sync::{mpsc, oneshot};

/// Scopes the three catalogue stores to a fixture and restores them on drop.
struct StoreGuard {
    previous: Vec<(&'static str, Option<String>)>,
}

impl StoreGuard {
    fn set(pairs: &[(&'static str, &std::path::Path)]) -> Self {
        let previous = pairs
            .iter()
            .map(|(key, _)| (*key, std::env::var(key).ok()))
            .collect();
        for (key, value) in pairs {
            std::env::set_var(key, value);
        }
        Self { previous }
    }
}

impl Drop for StoreGuard {
    fn drop(&mut self) {
        for (key, value) in &self.previous {
            match value {
                Some(value) => std::env::set_var(key, value),
                None => std::env::remove_var(key),
            }
        }
    }
}

async fn spawn_graph(name: &str) -> mpsc::Sender<MemoryGraphMessage> {
    let dir = std::env::temp_dir().join(format!("spire-reload-{name}-{}", std::process::id()));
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

#[tokio::test]
async fn a_capture_lands_in_the_graph_and_a_reload_replaces_it() {
    let _lock = spire_esp32::PLATFORM_DIR_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());

    let tmp = tempfile::tempdir().unwrap();
    let (boards, chips, platforms) = (
        tmp.path().join("boards"),
        tmp.path().join("chips"),
        tmp.path().join("platforms"),
    );
    for dir in [&boards, &chips, &platforms] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let _env = StoreGuard::set(&[
        ("SPIRE_BOARD_DIR", &boards),
        ("SPIRE_CHIP_DIR", &chips),
        ("SPIRE_PLATFORM_DIR", &platforms),
    ]);

    std::fs::write(
        chips.join("esp32p4.yaml"),
        "id: esp32p4\nname: ESP32-P4\nos: esp-idf\ncapabilities:\n  media:\n    \
         display: { interface: mipi-dsi }\n",
    )
    .unwrap();
    std::fs::write(
        boards.join("m5.yaml"),
        "id: m5\nname: M5\nos: esp-idf\nchip: esp32p4\nrealized:\n  media:\n    \
         display: { interface: mipi-dsi, via: esp32p4 }\n",
    )
    .unwrap();

    let graph = spawn_graph("capture").await;
    let count = seed_platforms(&graph).await.expect("seed");
    assert_eq!(count, 2, "one board and one chip");

    let profile = resolved_profile(&graph, "m5").await.expect("profile");
    let realizes = profile["realizes"].as_array().expect("realizes");
    assert!(
        realizes.iter().any(|r| r["capability"] == "media.display"),
        "the captured realization is missing: {profile}"
    );
    assert!(
        realizes.iter().any(|r| r["via"] == "esp32p4"),
        "the host chip is not the via: {profile}"
    );

    // Re-capture with a different capability set: the reload must replace, not accumulate.
    std::fs::write(
        boards.join("m5.yaml"),
        "id: m5\nname: M5\nos: esp-idf\nchip: esp32p4\nrealized:\n  io:\n    \
         usb: { role: device }\n",
    )
    .unwrap();

    let count = seed_platforms(&graph).await.expect("re-seed");
    assert_eq!(count, 2);

    let profile = resolved_profile(&graph, "m5").await.expect("profile");
    let realizes = profile["realizes"].as_array().expect("realizes");
    assert!(
        realizes.iter().any(|r| r["capability"] == "io.usb"),
        "the edited board was not re-seeded: {profile}"
    );
    assert!(
        !realizes.iter().any(|r| r["capability"] == "media.display"),
        "the old realization survived a reload instead of being replaced: {profile}"
    );
}
