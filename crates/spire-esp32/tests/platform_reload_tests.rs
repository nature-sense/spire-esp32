// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! End-to-end tests for the catalogue as **the graph, and nothing else**: an entry published into
//! the real memory-graph actor reads back through `resolved_profile`, an edit replaces what was
//! there, and a read-back (`platforms/reload`) answers with what the graph holds.
//!
//! Nothing here writes a catalogue file and nothing reads one: the entries are published through
//! `platform_write::publish` — the door a capture uses — and the only thing on disk is a board's
//! **picture**, which is an asset the screen draws rather than a definition.

use spire_core::actors::{Actor, MemoryGraphActor, MemoryGraphMessage};
use spire_esp32::actors::platform_codec::platform_json_to_spire;
use spire_esp32::actors::platform_tools::{add_handler, reload_handler, set_board_image, write_handler};
use spire_esp32::capabilities::resolved_profile;
use spire_esp32::platform::Platform;
use tokio::sync::{mpsc, oneshot};

/// Scopes an environment variable and restores it on drop.
struct EnvGuard {
    previous: Vec<(&'static str, Option<String>)>,
}

impl EnvGuard {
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

impl Drop for EnvGuard {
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

/// Publish a catalogue for the duration of one test and put back what was there before.
///
/// The snapshot is a process-global, and a test that leaves its own catalogue behind makes every
/// later lookup in this binary answer with it. `None` and an empty catalogue answer the same
/// lookup, so an empty one is what "there was nothing" is restored to.
struct CatalogueGuard {
    previous: Option<Vec<Platform>>,
}

impl CatalogueGuard {
    fn publish(catalogue: Vec<Platform>) -> Self {
        let previous = Platform::catalogue_snapshot();
        Platform::publish_catalogue(catalogue);
        Self { previous }
    }
}

impl Drop for CatalogueGuard {
    fn drop(&mut self) {
        Platform::publish_catalogue(self.previous.take().unwrap_or_default());
    }
}

/// A catalogue entry from the YAML a capture would have written, capability blocks included — the
/// form `platform/write` parses and [`spire_esp32::platform_write::publish`] publishes.
fn entry(yaml: &str) -> Platform {
    Platform::parse_catalogue_yaml(yaml).expect("the fixture parses")
}

#[tokio::test]
async fn a_captured_entry_reads_back_and_an_edit_replaces_it() {
    let _lock = spire_esp32::PLATFORM_CATALOGUE_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());

    let graph = spawn_graph("capture").await;
    let chip = entry(
        "id: esp32p4\nname: ESP32-P4\nos: esp-idf\ncapabilities:\n  media:\n    \
         display: { interface: mipi-dsi }\n",
    );
    let board = entry(
        "id: m5\nname: M5\nos: esp-idf\nchip: esp32p4\nrealized:\n  media:\n    \
         display: { interface: mipi-dsi, via: esp32p4 }\n",
    );
    spire_esp32::platform_write::publish(&graph, &chip)
        .await
        .expect("publish the chip");
    spire_esp32::platform_write::publish(&graph, &board)
        .await
        .expect("publish the board");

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

    // Re-capture with a different capability set: the write replaces, it does not accumulate.
    let edited = entry(
        "id: m5\nname: M5\nos: esp-idf\nchip: esp32p4\nrealized:\n  io:\n    \
         usb: { role: device }\n",
    );
    spire_esp32::platform_write::publish(&graph, &edited)
        .await
        .expect("publish the edit");

    let profile = resolved_profile(&graph, "m5").await.expect("profile");
    let realizes = profile["realizes"].as_array().expect("realizes");
    assert!(
        realizes.iter().any(|r| r["capability"] == "io.usb"),
        "the edited board did not land: {profile}"
    );
    assert!(
        !realizes.iter().any(|r| r["capability"] == "media.display"),
        "the old realization survived the edit instead of being replaced: {profile}"
    );
}

/// **The synchronous lookup answers as the graph does.** `Platform::from_registry` holds no graph
/// handle, so it reads the catalogue the graph last answered (`Platform::publish_catalogue`).
/// Publishing through the graph door hands the catalogue forward, so the lookup resolves a board
/// with its chip's build facts the moment the write lands — no reload, no restart.
#[tokio::test]
async fn the_synchronous_lookup_answers_from_the_graph() {
    let _lock = spire_esp32::PLATFORM_CATALOGUE_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let _catalogue = CatalogueGuard::publish(Vec::new());

    let graph = spawn_graph("snapshot").await;
    let chip = entry(
        "id: esp32p4\nname: ESP32-P4\nos: esp-idf\narchitecture:\n  cpu_family: riscv\n  \
         cpu: esp32p4\n  endian: little\n  target_triple: riscv32imafc-esp-espidf\n",
    );
    let board = entry("id: m5\nname: M5\nos: esp-idf\nchip: esp32p4\n");
    spire_esp32::platform_write::publish(&graph, &chip)
        .await
        .expect("publish the chip");
    spire_esp32::platform_write::publish(&graph, &board)
        .await
        .expect("publish the board");

    let resolved = Platform::from_registry("m5").expect("the published board resolves synchronously");
    assert_eq!(resolved.name, "M5");
    assert_eq!(
        resolved.architecture.target_triple, "riscv32imafc-esp-espidf",
        "the build facts came from the chip in the catalogue the graph answered"
    );

    // A write through the graph door: the entry the graph holds, renamed and published.
    let catalogue = spire_esp32::platform_catalogue::load_catalogue(&graph)
        .await
        .expect("the graph answers");
    let mut renamed = spire_esp32::platform_catalogue::entry_in(&catalogue, "m5")
        .expect("the graph holds the board");
    renamed.name = "M5 Renamed In The Graph".to_string();
    spire_esp32::platform_write::publish(&graph, &renamed)
        .await
        .expect("publish");
    assert_eq!(
        Platform::from_registry("m5").map(|p| p.name),
        Some("M5 Renamed In The Graph".to_string()),
        "a capture is visible to the synchronous lookup without a reload"
    );
}

/// **Add Picture…**, end to end: a chosen file is copied into the board picture directory and the
/// **graph entry** carries the picture — so `platforms/config` draws it and no catalogue file is
/// touched (there is none).
#[tokio::test]
async fn a_chosen_picture_is_copied_beside_the_board_and_reads_back_from_the_graph() {
    let _lock = spire_esp32::PLATFORM_CATALOGUE_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());

    let tmp = tempfile::tempdir().unwrap();
    let boards = tmp.path().join("boards");
    std::fs::create_dir_all(&boards).unwrap();
    let _env = EnvGuard::set(&[("SPIRE_BOARD_DIR", &boards)]);

    // The file a person picks, in a directory of its own — so the copy is observable.
    let pictures = tmp.path().join("pictures");
    std::fs::create_dir_all(&pictures).unwrap();
    let picked = pictures.join("M5 Core.png");
    std::fs::write(&picked, b"\x89PNG\r\n\x1a\n").unwrap();

    let graph = spawn_graph("picture").await;
    let board = entry(
        "id: m5\nname: M5\nos: esp-idf\nchip: esp32p4\n\
         provenance:\n  pins.i2c.sda:\n    source: https://shop.example/m5\n    confirmed: true\n\
         realized:\n  media:\n    display: { interface: mipi-dsi, via: esp32p4 }\n",
    );
    spire_esp32::platform_write::publish(&graph, &board)
        .await
        .expect("publish before the picture");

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
    let served = served_platform(&graph, "m5").await;
    assert_eq!(
        served.image.as_deref(),
        Some(copied.to_str().unwrap()),
        "the configuration screen would draw no picture"
    );
    assert!(
        served
            .provenance
            .as_ref()
            .is_some_and(|p| p.get("pins.i2c.sda").is_some_and(|e| e.confirmed)),
        "the provenance the entry carried did not survive the picture write"
    );

    // The picture directory holds the picture and nothing else: no catalogue file is written beside
    // it, because the graph is the record.
    let written: Vec<String> = std::fs::read_dir(&boards)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(written, vec!["M5 Core.png".to_string()]);

    // Adding the same file again is the same entry: the graph still carries one picture.
    set_board_image(&graph, &args).await.expect("re-attach");
    assert_eq!(
        served_platform(&graph, "m5").await.image.as_deref(),
        Some(copied.to_str().unwrap()),
        "the picture accumulated instead of being replaced"
    );
}

/// The entry as `platforms/config` reads it: the node's own props, decoded back to a `Platform`.
async fn served_platform(graph: &mpsc::Sender<MemoryGraphMessage>, id: &str) -> Platform {
    let (t, r) = oneshot::channel();
    graph
        .send(MemoryGraphMessage::GetPlatforms { reply_to: t })
        .await
        .expect("send get platforms");
    let nodes = r.await.expect("get reply").expect("get platforms");
    let node = nodes
        .iter()
        .find(|n| n["id"] == id)
        .unwrap_or_else(|| panic!("'{id}' is not in the graph"));
    platform_json_to_spire(node).expect("the node decodes to a platform")
}

/// **A name added while the app was running is in force for the next write** — the live half of the
/// vocabulary: `capabilities/add` writes the overlay node and installs it, and `platforms/reload`
/// reads it back out of the graph. No restart anywhere in the loop.
///
/// Driven through the **handlers**, because the claim is about the tools a capture calls: before the
/// addition the board's `sensing.pressure` role is dropped (a name the vocabulary does not know, and
/// a dropped name reads exactly like a board with no pressure sensor), and after it the same board
/// writes and reads back with the device in it.
#[tokio::test]
async fn a_name_added_while_the_app_was_running_is_used_by_the_next_write() {
    let _lock = spire_esp32::PLATFORM_CATALOGUE_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());

    let graph = spawn_graph("overlay").await;
    let write = write_handler(graph.clone());
    let add = add_handler(graph.clone());
    let reload = reload_handler(graph.clone());

    // A board with a BMP280 on its internal bus: a real part whose role the grammar does not name.
    let board = "id: env\nname: Environmental sense\nos: esp-idf\nchip: esp32p4\n\
                 devices:\n  bmp280: { role: sensing.pressure, part: BMP280, bus: i2c_internal }\n";
    let first = write(serde_json::json!({ "kind": "board", "content": board }))
        .await
        .expect("write the board");
    assert_eq!(
        first["ok"], false,
        "a role the vocabulary does not know must be refused, not dropped: {first}"
    );
    assert!(
        first["validation"]["refusals"].to_string().contains("sensing.pressure"),
        "the refusal does not name the role a person has to add: {first}"
    );
    assert!(
        spire_esp32::platform_catalogue::entry_in(
            &spire_esp32::platform_catalogue::load_catalogue(&graph)
                .await
                .expect("the graph answers"),
            "env"
        )
        .is_none(),
        "a refused board must not be in the graph"
    );

    // Add the name the way a person does — while the app is running, through the tool.
    let added = add(serde_json::json!({
        "categories": { "sensing": { "pressure": { "unit": "enum[kpa, hpa]" } } }
    }))
    .await
    .expect("capabilities/add replies");
    assert_eq!(added["ok"], true, "the addition was refused: {added}");
    assert!(
        added["paths"]
            .as_array()
            .is_some_and(|paths| paths.iter().any(|p| p == "sensing.pressure")),
        "the addition did not name what it added: {added}"
    );

    // The reload a capture runs: the vocabulary comes back out of the graph, and the catalogue with
    // it. Nothing is re-imported; both readings are what the graph already held.
    let reloaded = reload(serde_json::json!({})).await.expect("reload");
    assert_eq!(
        reloaded["vocabulary"], "installed",
        "the reload did not read the overlay out of the graph: {reloaded}"
    );

    // The same board, written again now that the name is known: the device role lands.
    let again = write(serde_json::json!({ "kind": "board", "content": board }))
        .await
        .expect("write the board");
    assert_eq!(again["ok"], true, "the board was refused: {again}");
    let after = resolved_profile(&graph, "env").await.expect("profile");
    assert!(
        after.to_string().contains("sensing.pressure"),
        "the role the addition named did not land: {after}"
    );

    // Leave the process as it was found: the embedded grammar, and nothing added.
    spire_esp32::capability_vocabulary::install("").expect("restore the floor");
}

/// **An edit published in the graph survives a read-back.** `platforms/reload` reads what the graph
/// holds — it has nothing to re-import and cannot put anything back over an edited entry, because
/// there is no second copy of the catalogue to put back.
#[tokio::test]
async fn an_edit_published_in_the_graph_survives_a_reload() {
    let _lock = spire_esp32::PLATFORM_CATALOGUE_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());

    let graph = spawn_graph("restart").await;
    let chip = entry("id: esp32p4\nname: ESP32-P4\nos: esp-idf\n");
    let board = entry(
        "id: m5\nname: M5\nos: esp-idf\nchip: esp32p4\nrealized:\n  media:\n    \
         display: { interface: mipi-dsi, via: esp32p4 }\n",
    );
    spire_esp32::platform_write::publish(&graph, &chip)
        .await
        .expect("publish the chip");
    spire_esp32::platform_write::publish(&graph, &board)
        .await
        .expect("publish the board");

    // An edit made in the graph: the board gains `io.usb`.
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

    let reloaded = reload_handler(graph.clone())(serde_json::json!({ "board": "m5" }))
        .await
        .expect("reload");
    assert_eq!(reloaded["ok"], true, "the reload failed: {reloaded}");
    assert_eq!(reloaded["count"], 2, "one board and one chip");
    assert!(
        reloaded["profile"].to_string().contains("io.usb"),
        "the read-back lost an edit the graph holds: {reloaded}"
    );
    let profile = resolved_profile(&graph, "m5").await.expect("profile");
    assert!(
        profile.to_string().contains("io.usb"),
        "the edit is not in the graph: {profile}"
    );
}

/// **A capture lands in the graph with no reload at all, and writes no file.** That is the whole
/// `board/capture` claim now that the graph is the catalogue: `platform/write` publishes the entry
/// (node, capability edges, a version) and nothing else.
#[tokio::test]
async fn a_capture_lands_in_the_graph_without_a_reload() {
    let _lock = spire_esp32::PLATFORM_CATALOGUE_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());

    let tmp = tempfile::tempdir().unwrap();
    let boards = tmp.path().join("boards");
    std::fs::create_dir_all(&boards).unwrap();
    let _env = EnvGuard::set(&[("SPIRE_BOARD_DIR", &boards)]);

    let graph = spawn_graph("capture-direct").await;
    let write = write_handler(graph.clone());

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

    // Nothing was written to disk: the picture directory is empty, so the entry exists only in the
    // graph that wrote it.
    assert!(
        std::fs::read_dir(&boards).unwrap().next().is_none(),
        "the capture wrote a file into {}: {:?}",
        boards.display(),
        std::fs::read_dir(&boards).unwrap().collect::<Vec<_>>()
    );
}
