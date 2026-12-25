// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! **The catalogue write** — publish one [`Platform`] entry into the graph, and keep its history.
//!
//! [`crate::platform_catalogue`] is the read authority and [`crate::platform_history`] the version
//! chain; this module is the door a write comes through. An entry is published as a graph node plus
//! the edges its capability blocks declare ([`MemoryGraphMessage::UpsertPlatform`]) — the same
//! writer the file import uses — and a version is appended when the content moved.
//!
//! # The one deletion a single-entry write has to make for itself
//!
//! Every edge a declaration produces hangs off the entry's own node, or off a `Pin` or `Device` node
//! the entry owns, so replacing the entry takes them with it. The exception is `via`: it runs
//! capability → chip, and an edge records nothing about *which* entry declared it. A pair the entry
//! no longer declares is therefore released here, and only when no entry in the catalogue declares
//! it any more. The graph-side writer cannot make that call — the declaration it would have to read
//! is the flattened one the caller owns (the store crate cannot walk the catalogue's trees).
//!
//! # History never fails a write
//!
//! The version chain is the record of what changed, not a gate on the change: a history write that
//! fails is logged and the publish still answers `Ok`, exactly as the seed does.

use std::collections::BTreeSet;

use serde_json::Value;
use spire_core::models::memory_graph::RelationshipType;
use spire_core::subsystems::graph::memory_graph::MemoryGraphMessage;
use tokio::sync::{mpsc, oneshot};

use crate::actors::platform_codec::platform_seed_payload_in;
use crate::capability_vocabulary::seeder_input;
use crate::platform::Platform;

/// Publish `platform` to the graph: replace its node and edges, release any `via` edge it no longer
/// declares, and append a version when its content moved.
///
/// `platform.blocks` must already carry the entry's capability blocks ([`Platform::parse_catalogue_yaml`]
/// or a graph decode both fill it): the payload hands them to the seeder, so an entry published
/// without them would replace a board's edges with none.
pub async fn publish(
    graph: &mpsc::Sender<MemoryGraphMessage>,
    platform: &Platform,
) -> Result<(), String> {
    // What the catalogue holds **now**: this entry's previous declaration (the `via` pairs it may be
    // dropping) and what every other entry still declares (the pairs that must stay).
    let before = crate::platform_catalogue::load_catalogue(graph).await?;
    let previous = before.iter().find(|p| p.id == platform.id).cloned();
    let mut claimed = via_pairs(platform.blocks.as_ref());
    for other in before.iter().filter(|p| p.id != platform.id) {
        claimed.extend(via_pairs(other.blocks.as_ref()));
    }

    let payload = platform_seed_payload_in(platform, &[]);
    let (tx, rx) = oneshot::channel();
    graph
        .send(MemoryGraphMessage::UpsertPlatform {
            platform: payload,
            reply_to: tx,
        })
        .await
        .map_err(|_| "memory graph unavailable".to_string())?;
    match rx.await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => return Err(format!("the graph refused the entry: {e}")),
        Err(e) => return Err(format!("the graph did not answer: {e}")),
    }

    // The `via` edges this entry used to declare and nobody declares any more. Read after the write,
    // so a pair the entry still declares is never released.
    if let Some(previous) = previous {
        for (capability, chip) in via_pairs(previous.blocks.as_ref()).difference(&claimed) {
            release_via_edge(graph, capability, chip).await?;
        }
    }

    if let Err(e) = crate::platform_history::record_platform_version(graph, platform).await {
        tracing::warn!(
            "[PlatformWrite] published '{}' but could not record a version: {e}",
            platform.id
        );
    }

    // **Hand the caller's catalogue forward.** What the graph holds now is what it held before, with
    // this entry replaced — known exactly, without a second read. Publishing it is what makes the
    // synchronous `Platform::from_registry` see a capture the moment it lands, instead of a stale
    // catalogue until the next restart. (`load_catalogue` above is deliberately *not* a publishing
    // read: it saw the catalogue before this write.)
    let mut after = before;
    match after.iter_mut().find(|p| p.id == platform.id) {
        Some(slot) => *slot = platform.clone(),
        None => after.push(platform.clone()),
    }
    Platform::publish_catalogue(after);
    Ok(())
}

/// The `via` pairs a declaration names: `(capability, chip)` for every realized capability that
/// names a chip to be realized through.
///
/// Read from the **flattened** form ([`seeder_input`]), which is what the writer stores: the raw
/// trees are the author's nesting, and re-deriving the flattening here would be a second
/// interpretation of the same declaration.
fn via_pairs(blocks: Option<&Value>) -> BTreeSet<(String, String)> {
    let Some(blocks) = blocks else {
        return BTreeSet::new();
    };
    seeder_input(blocks)
        .get("realizes")
        .and_then(|v| v.as_array())
        .into_iter()
        .flatten()
        .filter_map(|edge| {
            let capability = edge.get("capability").and_then(|v| v.as_str())?;
            let via = edge
                .get("properties")
                .and_then(|p| p.get("via"))
                .and_then(|v| v.as_str())?;
            (!via.is_empty()).then(|| (capability.to_string(), via.to_string()))
        })
        .collect()
}

/// Delete the `via` edge from `capability` to `chip`, if the graph still holds one.
///
/// The edge is looked up rather than assumed: a pair can be stale in the graph for a reason other
/// than this entry (a capability the vocabulary dropped refuses an edge at write time), and deleting
/// something that is not there must not fail the publish.
async fn release_via_edge(
    graph: &mpsc::Sender<MemoryGraphMessage>,
    capability: &str,
    chip: &str,
) -> Result<(), String> {
    let (tx, rx) = oneshot::channel();
    graph
        .send(MemoryGraphMessage::GetRelationships {
            node_id: capability.to_string(),
            reply_to: tx,
        })
        .await
        .map_err(|_| "memory graph unavailable".to_string())?;
    let edges = match rx.await {
        Ok(Ok(edges)) => edges,
        Ok(Err(e)) => return Err(format!("cannot read the edges of '{capability}': {e}")),
        Err(e) => return Err(format!("memory graph response error: {e}")),
    };
    for edge in edges {
        if edge.edge_type == RelationshipType::Via
            && edge.from_id == capability
            && edge.to_id == chip
        {
            let (tx, rx) = oneshot::channel();
            graph
                .send(MemoryGraphMessage::DeleteRelationship {
                    id: edge.id.clone(),
                    reply_to: tx,
                })
                .await
                .map_err(|_| "memory graph unavailable".to_string())?;
            match rx.await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    return Err(format!(
                        "cannot release the stale `via` edge {capability} → {chip}: {e}"
                    ))
                }
                Err(e) => return Err(format!("memory graph response error: {e}")),
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The pairs come from the flattened declaration the writer stores — a chip's `via` is a
    /// property of an edge, not a field of the entry, and a capability without one claims no chip.
    #[test]
    fn via_pairs_read_the_flattened_realizations() {
        let blocks = serde_json::json!({
            "realized": {
                "media": { "display": { "interface": "mipi-dsi", "via": "esp32p4" } },
                "io": { "usb": { "role": "device" } }
            }
        });
        let pairs = via_pairs(Some(&blocks));
        assert_eq!(
            pairs.into_iter().collect::<Vec<_>>(),
            vec![("media.display".to_string(), "esp32p4".to_string())],
            "one pair per declared `via`, and none for a capability that names no chip"
        );
        assert!(
            via_pairs(None).is_empty(),
            "an entry that declares nothing claims no chip"
        );
    }
}
