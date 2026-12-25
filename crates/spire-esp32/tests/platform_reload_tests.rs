// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! End-to-end test for `platforms/reload` (`platform_codec::seed_platforms`): write catalogue YAML
//! the way a capture does, seed the real graph, and prove the entry reads back — then edit it and
//! prove the re-seed **replaces** the old capability instead of accumulating it.
//!
//! The graph is the same actor the app runs, so this is the reload half of the `board/capture`
//! loop: a capture whose board does not appear in `resolved_profile` has not succeeded. Since the
//! graph became the catalogue, the two seeds are different requests: startup imports **only** what
//! the graph does not hold (`SeedMode::MissingOnly`), while `platforms/reload` replaces every entry
//! from its file (`SeedMode::Replace`) — both are exercised here.

use spire_core::actors::{Actor, MemoryGraphActor, MemoryGraphMessage};
use spire_esp32::actors::platform_codec::{platform_json_to_spire, seed_platforms, SeedMode};
use spire_esp32::actors::platform_tools::{reload_handler, set_board_image};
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
    let count = seed_platforms(&graph, SeedMode::MissingOnly)
        .await
        .expect("seed");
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

    // Re-capture with a different capability set: the reload must replace, not accumulate. This is
    // the explicit re-import (`Replace`): startup would have left the edited entry alone.
    std::fs::write(
        boards.join("m5.yaml"),
        "id: m5\nname: M5\nos: esp-idf\nchip: esp32p4\nrealized:\n  io:\n    \
         usb: { role: device }\n",
    )
    .unwrap();

    let count = seed_platforms(&graph, SeedMode::Replace)
        .await
        .expect("re-seed");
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

/// **The synchronous lookup answers as the graph does.** `Platform::from_registry` holds no graph
/// handle, so it reads the catalogue the graph last answered (`Platform::publish_catalogue`). The
/// seed publishes that answer, so the lookup resolves a board with its chip's build facts — and it
/// keeps resolving **the graph's** content after the export is rewritten behind its back, because
/// the file is a projection and the node is the record. A write through the graph door
/// (`platform_write::publish`) is visible at once: no reload, no restart.
#[tokio::test]
async fn the_synchronous_lookup_answers_from_the_graph_not_the_store() {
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
        "id: esp32p4\nname: ESP32-P4\nos: esp-idf\narchitecture:\n  cpu_family: riscv\n  \
         cpu: esp32p4\n  endian: little\n  target_triple: riscv32imafc-esp-espidf\n",
    )
    .unwrap();
    std::fs::write(
        boards.join("m5.yaml"),
        "id: m5\nname: M5\nos: esp-idf\nchip: esp32p4\n",
    )
    .unwrap();

    let graph = spawn_graph("snapshot").await;
    seed_platforms(&graph, SeedMode::MissingOnly)
        .await
        .expect("seed");

    let board = spire_esp32::platform::Platform::from_registry("m5")
        .expect("the seeded board resolves synchronously");
    assert_eq!(board.name, "M5");
    assert_eq!(
        board.architecture.target_triple, "riscv32imafc-esp-espidf",
        "the build facts came from the chip in the catalogue the graph answered"
    );

    // The export is rewritten outside the graph: the record is the node, so the lookup stands.
    std::fs::write(
        boards.join("m5.yaml"),
        "id: m5\nname: Renamed In The File\nos: esp-idf\nchip: esp32p4\n",
    )
    .unwrap();
    assert_eq!(
        spire_esp32::platform::Platform::from_registry("m5").map(|p| p.name),
        Some("M5".to_string()),
        "a rewritten export does not move the synchronous lookup"
    );

    // A write through the graph door: the entry the graph holds, renamed and published.
    let catalogue = spire_esp32::platform_catalogue::load_catalogue(&graph)
        .await
        .expect("the graph answers");
    let mut entry = spire_esp32::platform_catalogue::entry_in(&catalogue, "m5")
        .expect("the graph holds the board");
    entry.name = "M5 Renamed In The Graph".to_string();
    spire_esp32::platform_write::publish(&graph, &entry)
        .await
        .expect("publish");
    assert_eq!(
        spire_esp32::platform::Platform::from_registry("m5").map(|p| p.name),
        Some("M5 Renamed In The Graph".to_string()),
        "a capture is visible to the synchronous lookup without a reload"
    );
}

/// **Add Picture…**, end to end: a chosen file is copied beside the board, the **graph entry**
/// carries the picture, and the board's export is re-rendered from that entry — so `platforms/config`
/// draws the picture, and a fresh graph seeded from the export draws it too.
///
/// The record is the graph: the entry is read from it, `image:` is set on the entry, and the write
/// publishes it (node, edges, a version). The file is the projection, so the `# Source:` **comment**
/// is gone after the re-render — a comment is not a fact an entry holds. `provenance:` is the
/// carrier now, which is why the fixture states one and the export keeps it.
#[tokio::test]
async fn a_chosen_picture_is_copied_beside_the_board_and_reads_back_from_the_graph() {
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
        "id: esp32p4\nname: ESP32-P4\nos: esp-idf\n",
    )
    .unwrap();
    // A captured board: provenance the capture recorded, and no `image:` yet.
    std::fs::write(
        boards.join("m5.yaml"),
        "id: m5\nname: M5\nos: esp-idf\nchip: esp32p4\n\
         provenance:\n  pins.i2c.sda:\n    source: https://shop.example/m5\n    confirmed: true\n\
         realized:\n  media:\n    display: { interface: mipi-dsi, via: esp32p4 }\n",
    )
    .unwrap();

    // The file a person picks, in a directory of its own — so the copy is observable.
    let pictures = tmp.path().join("pictures");
    std::fs::create_dir_all(&pictures).unwrap();
    let picked = pictures.join("M5 Core.png");
    std::fs::write(&picked, b"\x89PNG\r\n\x1a\n").unwrap();

    let graph = spawn_graph("picture").await;
    seed_platforms(&graph, SeedMode::MissingOnly)
        .await
        .expect("seed before the picture");

    let args = serde_json::json!({
        "board": "m5",
        "image_path": picked.display().to_string(),
    });
    let reply = set_board_image(&graph, &args).await.expect("attach");
    assert_eq!(reply["ok"], true, "the picture was refused: {reply}");

    let copied = boards.join("M5 Core.png");
    assert_eq!(reply["image"], copied.display().to_string());
    assert!(copied.is_file(), "nothing was copied beside the board");
    assert!(picked.is_file(), "the original must be copied, not moved");

    // What `platforms/config` decodes: the node's props, read back the way the screen reads them.
    let (t, r) = oneshot::channel();
    graph
        .send(MemoryGraphMessage::GetPlatforms { reply_to: t })
        .await
        .expect("send get platforms");
    let nodes = r.await.expect("get reply").expect("get platforms");
    let node = nodes
        .iter()
        .find(|n| n["id"] == "m5")
        .expect("the board is in the graph");
    let served = platform_json_to_spire(node).expect("the node decodes to a platform");
    assert_eq!(
        served.image.as_deref(),
        Some(copied.to_str().unwrap()),
        "the configuration screen would draw no picture"
    );

    // The export is the render of that entry: the picture by bare file name, and the provenance the
    // entry holds — not the comments the file used to carry.
    let yaml = std::fs::read_to_string(boards.join("m5.yaml")).unwrap();
    assert!(
        yaml.contains("image: M5 Core.png"),
        "the export does not name the picture: {yaml}"
    );
    assert!(
        yaml.contains("provenance:"),
        "the export lost the entry's provenance: {yaml}"
    );

    // Adding the same file again is the same entry, so the export does not grow a second picture.
    set_board_image(&graph, &args).await.expect("re-attach");
    let yaml = std::fs::read_to_string(boards.join("m5.yaml")).unwrap();
    assert_eq!(
        yaml.matches("image:").count(),
        1,
        "the image accumulated instead of being replaced: {yaml}"
    );
}

/// **A name added while the app was running is picked up by the next reload** — the live half of the
/// phase: `platforms/reload` re-reads the overlay beside `seed_platforms`, so "restart the app" is
/// not part of adding a capability.
///
/// Driven through the **handler**, not `seed_platforms`, because the claim is about the tool a capture
/// calls: before the file exists the seeder drops `sensing.pressure` (it is not a name the vocabulary
/// knows, and a dropped name reads exactly like a board with no pressure sensor), and after it exists
/// — with no re-spawn and no restart — the same call returns the profile with the capability in it.
#[tokio::test]
async fn a_reload_picks_up_a_name_added_while_the_app_was_running() {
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
    // The overlay starts **absent**, which is the normal case and the honest "before".
    let overlay = tmp.path().join("capabilities.yaml");
    assert!(
        !overlay.exists(),
        "the fixture must start without an overlay"
    );
    let _env = StoreGuard::set(&[
        ("SPIRE_BOARD_DIR", &boards),
        ("SPIRE_CHIP_DIR", &chips),
        ("SPIRE_PLATFORM_DIR", &platforms),
        ("SPIRE_VOCABULARY_FILE", &overlay),
    ]);

    std::fs::write(
        chips.join("esp32p4.yaml"),
        "id: esp32p4\nname: ESP32-P4\nos: esp-idf\n",
    )
    .unwrap();
    // A board with a BMP280 on its internal bus: a real part whose role the grammar does not name.
    std::fs::write(
        boards.join("env.yaml"),
        "id: env\nname: Environmental sense\nos: esp-idf\nchip: esp32p4\n\
         devices:\n  bmp280: { role: sensing.pressure, part: BMP280, bus: i2c_internal }\n",
    )
    .unwrap();

    let graph = spawn_graph("overlay").await;
    let reload = reload_handler(graph.clone());
    let args = serde_json::json!({ "board": "env" });

    let before = reload(args.clone()).await.expect("reload");
    assert_eq!(before["ok"], true, "the reload failed: {before}");
    assert_eq!(before["count"], 2, "one board and one chip");
    assert!(
        before.get("vocabulary").is_none(),
        "an absent overlay must reply exactly as before: {before}"
    );
    assert!(
        !mentions_pressure(&before["profile"]),
        "the unknown role was stored before the name existed: {before}"
    );

    // Write the overlay the way a person does — while the app is running.
    std::fs::write(
        &overlay,
        "categories:\n  sensing:\n    pressure: { unit: \"enum[kpa, hpa]\" }\n",
    )
    .unwrap();

    // The same call again, with no restart in between: it re-reads the file, then seeds.
    let after = reload(args).await.expect("reload after the overlay");
    assert_eq!(
        after["vocabulary"], "installed",
        "the reload did not install the overlay it was handed: {after}"
    );
    assert!(
        mentions_pressure(&after["profile"]),
        "the reload did not pick up the name added while the app was running: {after}"
    );

    // Leave the process as it was found.
    spire_esp32::capability_overlay::install_at(&tmp.path().join("absent.yaml"))
        .expect("restore the floor");
}

/// **A restart seed leaves an edited entry alone.** The graph is the catalogue: an entry it holds
/// under the current schema is the record, so startup imports only what the graph does not have —
/// the failure this replaces was a stale fixture put back over an edited board on every start.
///
/// The other half of the claim is in the same test: an explicit `platforms/reload` *is* the request
/// to re-read the files, and it puts the fixture back.
#[tokio::test]
async fn a_restart_seed_leaves_an_edited_entry_alone() {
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
        "id: esp32p4\nname: ESP32-P4\nos: esp-idf\n",
    )
    .unwrap();
    std::fs::write(
        boards.join("m5.yaml"),
        "id: m5\nname: M5\nos: esp-idf\nchip: esp32p4\nrealized:\n  media:\n    \
         display: { interface: mipi-dsi, via: esp32p4 }\n",
    )
    .unwrap();

    let graph = spawn_graph("restart").await;
    seed_platforms(&graph, SeedMode::MissingOnly)
        .await
        .expect("first start");

    // An edit made in the graph: the board gains `io.usb`. The fixture on disk knows nothing of it.
    let mut edited = spire_esp32::platform_catalogue::resolve(&graph, "m5")
        .await
        .expect("read the catalogue")
        .expect("the board is in the graph");
    let mut blocks = edited.blocks.clone().expect("the entry carries its blocks");
    blocks["realized"]["io"] = serde_json::json!({ "usb": { "role": "device" } });
    edited.blocks = Some(blocks);
    spire_esp32::platform_write::publish(&graph, &edited)
        .await
        .expect("publish the edit");

    // A restart: the same seed, from the same stale fixture.
    seed_platforms(&graph, SeedMode::MissingOnly)
        .await
        .expect("second start");
    let profile = resolved_profile(&graph, "m5").await.expect("profile");
    assert!(
        profile.to_string().contains("io.usb"),
        "the restart seed clobbered an edited entry: {profile}"
    );
    let fixture = std::fs::read_to_string(boards.join("m5.yaml")).unwrap();
    assert!(
        !fixture.contains("usb"),
        "the fixture itself was rewritten by the seed: {fixture}"
    );

    // `platforms/reload` is the explicit re-import, and it does put the fixture back.
    seed_platforms(&graph, SeedMode::Replace)
        .await
        .expect("reload");
    let profile = resolved_profile(&graph, "m5").await.expect("profile");
    assert!(
        !profile.to_string().contains("io.usb"),
        "a reload did not re-import the fixture: {profile}"
    );
}

/// Whether a resolved profile carries `sensing.pressure` — as a device role or a capability, whichever
/// the projection calls it, so the assertion is about the name being present and not about its key.
fn mentions_pressure(profile: &serde_json::Value) -> bool {
    profile.to_string().contains("sensing.pressure")
}

/// **A capture lands in the graph with no reload at all**, and the export it renders is itself a
/// fixture a fresh graph seeds from. That is the whole `board/capture` claim now that the graph is
/// the catalogue: `platform/write` publishes the entry (node, capability edges, a version) and the
/// YAML beside it is a projection of that entry.
#[tokio::test]
async fn a_capture_lands_in_the_graph_without_a_reload() {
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

    let graph = spawn_graph("capture-direct").await;
    let write = spire_esp32::actors::platform_tools::write_handler(graph.clone());

    let chip = "id: esp32p4\nname: ESP32-P4\nos: esp-idf\nfamily: esp32\n\
                library_hints:\n  - text: IDF target esp32p4\n    \
                source: https://docs.espressif.com/esp32p4\n    confirmed: true\n\
                architecture:\n  cpu_family: riscv\n  cpu: esp32p4\n  endian: little\n  \
                target_triple: riscv32imafc-esp-espidf\n\
                capabilities:\n  media:\n    display: { interface: mipi-dsi }\n";
    let chip_reply = write(serde_json::json!({ "kind": "chip", "content": chip }))
        .await
        .expect("write the chip");
    assert_eq!(chip_reply["ok"], true, "the chip was refused: {chip_reply}");

    let board = "id: m5\nname: M5\nos: esp-idf\nchip: esp32p4\nrealized:\n  media:\n    \
                 display: { interface: mipi-dsi, via: esp32p4 }\n";
    let board_reply = write(serde_json::json!({ "kind": "board", "content": board }))
        .await
        .expect("write the board");
    assert_eq!(
        board_reply["ok"], true,
        "the board was refused: {board_reply}"
    );
    assert_eq!(board_reply["graph"], true);

    // No reload: the profile is read straight after the write.
    let profile = resolved_profile(&graph, "m5").await.expect("profile");
    let realizes = profile["realizes"].as_array().expect("realizes");
    assert!(
        realizes
            .iter()
            .any(|r| r["capability"] == "media.display" && r["via"] == "esp32p4"),
        "the written entry does not resolve as intended: {profile}"
    );

    // And the export is a fixture a fresh graph seeds from: the same board, its capability intact.
    let fresh = spawn_graph("capture-direct-fresh").await;
    seed_platforms(&fresh, SeedMode::MissingOnly)
        .await
        .expect("seed from the exports");
    let profile = resolved_profile(&fresh, "m5").await.expect("profile");
    assert!(
        profile.to_string().contains("media.display"),
        "the export is not a document a fresh graph can seed from: {profile}"
    );
}
