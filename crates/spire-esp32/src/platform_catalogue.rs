// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! **The catalogue read** — the graph's `Platform` nodes as [`Platform`] entries.
//!
//! The catalogue lives in the graph (see `docs/platform-graph-source-of-truth.md`); this module is
//! the one reader that turns the graph's `Platform` nodes back into the typed entries every caller
//! works with. One reader, so "what does the graph hold" has one answer: the listing, a resolution
//! and any later caller all decode through [`catalogue_from_nodes`], which is also the only place
//! that decides what a duplicate id means.
//!
//! # One derivation, no second source
//!
//! [`resolve_in`] takes a board's build facts from the **chip in the same catalogue** rather than
//! from a file on disk — it is [`Platform::from_catalogue`], the same rule the synchronous lookup
//! applies. `Platform::build_facts` reads the chip store, which is right for an entry loaded out of
//! YAML, but a catalogue read from the graph must not then consult a file for half of its answer —
//! that is the second source this migration exists to remove. A chip the catalogue does not hold
//! leaves the board's own facts alone, exactly as `build_facts` does.
//!
//! # The sync lookup reads this module's answer, through a snapshot
//!
//! [`Platform::load_registry`] and `Platform::from_registry` are synchronous and hold no graph
//! handle, so they answer from the last catalogue the graph gave an async caller
//! ([`Platform::publish_catalogue`]). The publishing is explicit and belongs to the caller that has
//! an *answer*: a listing, the seed's read-back, and a write *after* it landed. [`load_catalogue`]
//! does not publish on its own — `platform_write::publish` reads the catalogue **before** it writes,
//! and publishing there would make the pre-write catalogue the process's latest answer.
//!
//! # An empty graph is an empty catalogue, not an error
//!
//! A graph that has not been seeded yet answers with no nodes. That is a state a caller may fall
//! back from (the YAML seeds are still the import fixtures); a *failed* read is an `Err` and stays
//! one, because "no entries" and "could not read entries" are different answers.

use serde_json::Value;
use spire_core::subsystems::graph::memory_graph::MemoryGraphMessage;
use tokio::sync::{mpsc, oneshot};

use crate::actors::platform_codec::platform_json_to_spire;
use crate::platform::Platform;

/// Every catalogue entry the graph holds, in the store's order, deduplicated by id.
///
/// The graph keys a platform node by its id (`id` is the node name), so a duplicate is a store
/// accident rather than two entries; the first one wins, the same precedence rule the YAML union
/// (`Platform::load_registry_in`) draws, so a listing cannot show one entry twice.
pub async fn load_catalogue(
    graph: &mpsc::Sender<MemoryGraphMessage>,
) -> Result<Vec<Platform>, String> {
    let (reply, rx) = oneshot::channel();
    graph
        .send(MemoryGraphMessage::GetPlatforms { reply_to: reply })
        .await
        .map_err(|_| "Memory graph actor not available".to_string())?;
    match rx.await {
        Ok(Ok(nodes)) => Ok(catalogue_from_nodes(&nodes)),
        Ok(Err(e)) => Err(e.to_string()),
        Err(e) => Err(format!("Memory graph response error: {e}")),
    }
}

/// The typed entries behind the graph's `Platform` nodes.
///
/// A node that does not decode is skipped rather than failing the whole read: one unreadable entry
/// must not take the catalogue's other entries with it, the same call `platform_history` makes for
/// an unreadable version node.
pub fn catalogue_from_nodes(nodes: &[Value]) -> Vec<Platform> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::with_capacity(nodes.len());
    for node in nodes {
        if let Some(platform) = platform_json_to_spire(node) {
            if seen.insert(platform.id.clone()) {
                out.push(platform);
            }
        }
    }
    out
}

/// Resolve `id` against the graph's catalogue, with a board's build facts resolved from the chip in
/// that same catalogue.
///
/// `None` when the catalogue does not hold `id` — never a guess, the same contract
/// `Platform::from_catalogue` states.
pub async fn resolve(
    graph: &mpsc::Sender<MemoryGraphMessage>,
    id: &str,
) -> Result<Option<Platform>, String> {
    let catalogue = load_catalogue(graph).await?;
    Ok(resolve_in(&catalogue, id))
}

/// Resolve `id` against a catalogue already read — the pure half of [`resolve`].
///
/// The rule is [`Platform::from_catalogue`], and this is that function: the chip is looked up in
/// `catalogue`, not on disk — one derivation, no second source. Keeping the two doors on one
/// implementation is what makes a build that resolved against the graph and a lookup that resolved
/// against the snapshot (`Platform::from_registry`) agree about a board's build facts.
pub fn resolve_in(catalogue: &[Platform], id: &str) -> Option<Platform> {
    Platform::from_catalogue(id, catalogue)
}

/// The entry the graph holds under `id`, **as the graph holds it** — no chip facts merged in.
///
/// This is the form a write must start from. [`resolve_in`] exists for *readers*: a build or a
/// wizard wants a board's triple, and taking it from the chip in the same catalogue is one
/// derivation. A writer must not: a resolved board carries its chip's `architecture`, `toolchain`
/// and `sysroot`, so publishing it would stamp those facts on the board node and render them into
/// the board's export — a board restating its chip's build facts, which is exactly what the
/// catalogue schema refuses.
pub fn entry_in(catalogue: &[Platform], id: &str) -> Option<Platform> {
    catalogue.iter().find(|p| p.id == id).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actors::platform_codec::platform_to_registry_json;
    use crate::platform::{
        PlatformArchitecture, PlatformSysroot, PlatformToolchain, ProvenanceEntry,
    };
    use spire_core::actors::Actor;
    use spire_core::subsystems::graph::memory_graph::MemoryGraphActor;

    /// A real `MemoryGraphActor` over a fresh in-memory store, so the read is the real
    /// `BootstrapPlatforms`/`GetPlatforms` round-trip, not a stand-in.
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

    /// Seed the catalogue through the seeder the app uses, so the nodes are written the real way.
    async fn seed(graph: &mpsc::Sender<MemoryGraphMessage>, platforms: &[Platform]) {
        let payload: Vec<Value> = platforms.iter().map(platform_to_registry_json).collect();
        let (reply, rx) = oneshot::channel();
        graph
            .send(MemoryGraphMessage::BootstrapPlatforms {
                platforms: payload,
                reply_to: reply,
            })
            .await
            .expect("send BootstrapPlatforms");
        rx.await.expect("bootstrap reply").expect("bootstrap");
    }

    fn chip() -> Platform {
        Platform {
            id: "esp32p4".into(),
            name: "ESP32-P4".into(),
            os: "esp-idf".into(),
            architecture: PlatformArchitecture {
                cpu_family: "riscv".into(),
                cpu: "esp32p4".into(),
                endian: "little".into(),
                target_triple: "riscv32imafc-esp-espidf".into(),
                march: None,
            },
            toolchain: PlatformToolchain::default(),
            sysroot: PlatformSysroot::default(),
            device: None,
            family: Some("esp32".into()),
            chip: None,
            bsp: None,
            image: None,
            library_hints: Some(vec![crate::platform::LibraryHint {
                text: "the chip's own notes".into(),
                source: None,
                confirmed: false,
            }]),
            provenance: None,
            blocks: Some(serde_json::json!({
                "capabilities": { "radio": { "wifi": {} } }
            })),
        }
    }

    fn board() -> Platform {
        let mut provenance = crate::platform::Provenance::new();
        provenance.insert(
            "pins.i2c.sda".into(),
            ProvenanceEntry {
                source: Some("https://example.invalid/schematic.pdf".into()),
                confirmed: true,
            },
        );
        provenance.insert(
            "devices.pmic.address".into(),
            ProvenanceEntry {
                source: Some("https://example.invalid/bsp/pmic.c".into()),
                confirmed: false,
            },
        );
        Platform {
            id: "m5stack-core-s3".into(),
            name: "M5Stack Core S3".into(),
            os: "esp-idf".into(),
            // A board states no build facts: they are its chip's.
            architecture: PlatformArchitecture::default(),
            toolchain: PlatformToolchain::default(),
            sysroot: PlatformSysroot::default(),
            device: None,
            family: Some("esp32".into()),
            chip: Some("esp32p4".into()),
            bsp: Some("m5stack_core_s3".into()),
            image: Some("m5stack-core-s3.png".into()),
            library_hints: Some(vec![crate::platform::LibraryHint {
                text: "the board's own notes".into(),
                source: Some("https://example.invalid/wiki".into()),
                confirmed: false,
            }]),
            provenance: Some(provenance),
            blocks: Some(serde_json::json!({
                "pins": { "i2c": { "sda": "GPIO7", "scl": "GPIO8" } },
                "realized": { "media": { "camera": { "interface": "mipi-csi" } } }
            })),
        }
    }

    /// The graph **is** the record: the whole entry — its typed facts, its capability blocks, its
    /// provenance and its display name — comes back out of the store, not just out of the codec.
    #[tokio::test]
    async fn the_graph_answers_the_whole_entry_including_blocks_and_provenance() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let graph = fresh_graph(tmp.path()).await;
        seed(&graph, &[board(), chip()]).await;

        let catalogue = load_catalogue(&graph).await.expect("load");
        let stored = catalogue
            .iter()
            .find(|p| p.id == "m5stack-core-s3")
            .expect("the board is in the graph");

        assert_eq!(
            stored.name, "M5Stack Core S3",
            "the display name survives the node round-trip"
        );
        assert_eq!(stored.chip.as_deref(), Some("esp32p4"));
        assert_eq!(stored.bsp.as_deref(), Some("m5stack_core_s3"));
        assert_eq!(stored.image.as_deref(), Some("m5stack-core-s3.png"));
        assert_eq!(
            stored.blocks,
            board().blocks,
            "the capability blocks are the node's, not a second file read"
        );
        assert_eq!(
            stored.provenance,
            board().provenance,
            "structured provenance survives the node round-trip"
        );
        assert!(
            stored
                .provenance
                .as_ref()
                .is_some_and(|p| p.get("pins.i2c.sda").is_some_and(|e| e.confirmed)),
            "a status per fact is not flattened to a single flag"
        );
    }

    /// A graph nobody has seeded yet is an empty catalogue, not a failed read.
    #[tokio::test]
    async fn an_empty_graph_answers_an_empty_catalogue_rather_than_an_error() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let graph = fresh_graph(tmp.path()).await;
        let catalogue = load_catalogue(&graph).await.expect("load");
        assert!(catalogue.is_empty(), "{catalogue:?}");
        assert!(
            resolve(&graph, "anything")
                .await
                .expect("resolve")
                .is_none(),
            "an unknown id is None, not a guess"
        );
    }

    /// A board resolves its build facts from the **chip in the same catalogue** — not from a file
    /// on disk, and not from the empty facts the board itself states.
    #[tokio::test]
    async fn a_board_resolves_its_build_facts_from_the_chip_in_the_same_catalogue() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let graph = fresh_graph(tmp.path()).await;
        seed(&graph, &[board(), chip()]).await;

        let resolved = resolve(&graph, "m5stack-core-s3")
            .await
            .expect("resolve")
            .expect("the board resolves");
        assert_eq!(
            resolved.architecture.target_triple, "riscv32imafc-esp-espidf",
            "the board's build facts are its chip's"
        );
        assert_eq!(
            resolved.name, "M5Stack Core S3",
            "the board keeps its own identity"
        );
        assert_eq!(
            resolved.chip.as_deref(),
            Some("esp32p4"),
            "resolving does not lose which chip the board declares"
        );

        let silicon = resolve(&graph, "esp32p4")
            .await
            .expect("resolve")
            .expect("the chip resolves");
        assert_eq!(silicon.architecture.cpu, "esp32p4");
    }

    /// A board whose chip the catalogue does not hold keeps its own facts rather than being
    /// refused: an incomplete catalogue still answers what it has.
    #[tokio::test]
    async fn a_board_whose_chip_is_absent_keeps_its_own_facts() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let graph = fresh_graph(tmp.path()).await;
        seed(&graph, &[board()]).await;

        let resolved = resolve(&graph, "m5stack-core-s3")
            .await
            .expect("resolve")
            .expect("the board resolves");
        assert_eq!(resolved.id, "m5stack-core-s3");
        assert_eq!(
            resolved.architecture.target_triple, "",
            "no chip in the catalogue leaves the board's own (empty) facts"
        );
    }

    /// One id answers once: a store accident that wrote the same platform twice cannot make the
    /// catalogue list it twice.
    #[test]
    fn a_duplicate_node_answers_once() {
        let node = platform_to_registry_json(&board());
        let catalogue = catalogue_from_nodes(&[node.clone(), node]);
        assert_eq!(
            catalogue.len(),
            1,
            "the first copy wins, the rest are dropped"
        );
        assert_eq!(catalogue[0].id, "m5stack-core-s3");
    }
}
