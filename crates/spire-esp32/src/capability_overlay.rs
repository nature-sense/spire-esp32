// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! The **capability overlay** — the additions a person makes over the embedded vocabulary, held as
//! one graph node.
//!
//! The grammar ships embedded in [`spire_core::app_model::capability_vocabulary`], and embedded is
//! the **floor**: an overlay can add a name, an `enum[...]` option or a whole category, and can
//! never remove or change the structure of anything the binary already validates against. That
//! asymmetry is the point — the overlay holds a person's *additions*, so an upgrade can never be at
//! odds with its contents, and an addition written against an older release can only ask for more
//! than this binary knows, never for less.
//!
//! **There is no file.** The overlay is one [`AttrNode`] (`capability_vocabulary`, subtype
//! `capability_vocabulary_overlay`) in the shared knowledge store — the same store the catalogue
//! lives in, written through [`crate::graph_io`] — and it is read at startup and after every
//! `capabilities/add`. A process whose graph holds no such node has no overlay, which is the normal
//! case and means the embedded grammar.
//!
//! This is a module of its own rather than lines inside [`crate::capability_vocabulary`] because that
//! file is a shim which carries no logic of its own, and *which store the overlay lives in* is this
//! application's fact rather than the shared crate's.

use serde_json::{json, Value};
use spire_core::models::memory_graph::AttrNode;
use spire_core::subsystems::graph::memory_graph::MemoryGraphMessage;
use tokio::sync::mpsc;

use crate::graph_io::{decode_props, encode_props, merge_node, query_nodes};

/// `node_type` of the node holding the overlay. One node, named for what it is, so a reader asking
/// for the vocabulary overlay cannot pick up a catalogue entry or a version.
pub const VOCABULARY_NODE_TYPE: &str = "capability_vocabulary";
/// `subtype` of the node holding the overlay — what the read filters on.
pub const VOCABULARY_SUBTYPE: &str = "capability_vocabulary_overlay";
/// The node's name. One overlay per store, so the name is a constant rather than a parameter: a
/// second node would be a second overlay, which is a grammar nobody wrote.
const NODE_NAME: &str = "overlay";
/// Property the overlay document rides on. The store reserves `name` and `description`, so the
/// document is a property of its own; [`encode_props`] stores it as canonical JSON under the
/// `json_` prefix and [`decode_props`] parses it back, so the tree survives the boundary.
const P_OVERLAY: &str = "overlay";

/// What a read-and-install did. The caller logs it, so "nothing to add" and "I could not read it"
/// never become the same silence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Overlay {
    /// No node: the embedded grammar stands.
    Absent,
    /// The stored overlay was accepted. It may add nothing — an overlay that only restates the
    /// grammar is not an error, it is a document with no additions — and what it did add is now in
    /// force.
    Installed,
    /// The stored overlay was refused **whole**, so the embedded grammar stands. Each entry is a
    /// refusal naming the path and the property it refused.
    Refused(Vec<String>),
}

/// What one `capabilities/add` did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Added {
    /// True when the additions were accepted, stored and installed.
    pub installed: bool,
    /// The refusals, when they were not. Empty on success.
    pub refusals: Vec<String>,
    /// The capability paths the addition brought into the vocabulary — the answer to "what did that
    /// change", read from the vocabulary in force before and after rather than from the document.
    pub paths: Vec<String>,
}

// ============================================================================
// Reading
// ============================================================================

/// The overlay document the graph holds, or `Null` when it holds none.
///
/// The distinction a read draws between an absent node and an unreadable one, for the reason
/// [`crate::platform_catalogue::load_catalogue`] draws it: *"I have no additions"* and *"I could not
/// read my additions"* are different answers, and only one of them is normal. A node that is there
/// and carries no decodable document is a refusal to report, not an empty overlay quietly restored.
pub async fn stored(graph: &mpsc::Sender<MemoryGraphMessage>) -> Result<Value, String> {
    let nodes = query_nodes(
        graph,
        Some(VOCABULARY_NODE_TYPE),
        Some(VOCABULARY_SUBTYPE),
        None,
        1,
    )
    .await?;
    let Some(node) = nodes.first() else {
        return Ok(Value::Null);
    };
    let props = decode_props(&node.properties);
    let overlay = props
        .iter()
        .find(|(key, _)| key == P_OVERLAY)
        .map(|(_, value)| value.clone())
        .unwrap_or(Value::Null);
    if !overlay.is_object() && !overlay.is_null() {
        return Err(
            "the stored capability overlay is not a `categories:` document — clear the \
             `capability_vocabulary` node to return to the embedded grammar"
                .to_string(),
        );
    }
    Ok(overlay)
}

/// Read the overlay out of the graph and install it, all-or-nothing.
///
/// `Err` only when the graph could not be read; a **refusal** is an `Ok(Overlay::Refused)`, because
/// it is a fact about a document rather than a failure of the app.
pub async fn install(graph: &mpsc::Sender<MemoryGraphMessage>) -> Result<Overlay, String> {
    let overlay = stored(graph).await?;
    if overlay.is_null() {
        // A node that is gone restores the embedded grammar, which is why an absent overlay installs
        // an empty document: the overlay is a document a person may remove, so "gone" has to mean
        // "gone" rather than "last time's names".
        crate::capability_vocabulary::install_value(Value::Null)
            .map_err(|refusals| refusals.join("; "))?;
        return Ok(Overlay::Absent);
    }
    match crate::capability_vocabulary::install_value(overlay) {
        Ok(()) => Ok(Overlay::Installed),
        Err(refusals) => Ok(Overlay::Refused(refusals)),
    }
}

/// Install the overlay and log what happened — the one entry point both callers use, so startup and
/// the reload a `capabilities/add` implies cannot disagree about what is read or what a refusal
/// means.
///
/// A refused overlay is **loud and harmless**: the refusals go out at `warn` with the paths named
/// and the embedded grammar stands, because a merge that silently dropped a line would turn a typo
/// back into the silent absence the whole vocabulary exists to prevent.
pub async fn install_and_report(
    graph: &mpsc::Sender<MemoryGraphMessage>,
) -> Result<Overlay, String> {
    let outcome = install(graph).await;
    match &outcome {
        Ok(Overlay::Absent) => {
            tracing::debug!(
                "capability overlay: no overlay node in the graph - the embedded grammar stands"
            );
        }
        Ok(Overlay::Installed) => {
            tracing::info!("capability overlay installed from the graph");
        }
        Ok(Overlay::Refused(refusals)) => {
            tracing::warn!(
                refusals = ?refusals,
                "capability overlay refused whole - the embedded grammar stands; an overlay may add a name, an `enum[...]` option or a category, and never retype or remove one"
            );
        }
        Err(err) => {
            tracing::warn!("capability overlay: {err} - the embedded grammar stands");
        }
    }
    outcome
}

// ============================================================================
// Adding
// ============================================================================

/// Fold `additions` into the stored overlay, store the result, and put it in force.
///
/// The three steps are in that order because the **graph is the record**: the addition is checked
/// against the floor and the overlay already stored, then written, and only then installed. A
/// refusal leaves both the graph and the process exactly as they were.
///
/// `additions` is one `categories:` document — the same shape the old `capabilities.yaml` held, as
/// JSON rather than as text.
pub async fn add(
    graph: &mpsc::Sender<MemoryGraphMessage>,
    additions: &Value,
) -> Result<Added, String> {
    let existing = stored(graph).await?;
    let combined = crate::capability_vocabulary::accumulated(&existing, additions);
    // The same check the install makes, run first: a document the grammar refuses must not be
    // written, or the next startup would find a node it drops and the name would be gone with no
    // trace of why.
    if let Err(refusals) = crate::capability_vocabulary::check_value(&combined) {
        return Ok(Added {
            installed: false,
            refusals,
            paths: Vec::new(),
        });
    }
    let before = known_paths();
    store(graph, &combined).await?;
    crate::capability_vocabulary::install_value(combined.clone())
        .map_err(|refusals| refusals.join("; "))?;
    let paths: Vec<String> = known_paths()
        .into_iter()
        .filter(|path| !before.contains(path))
        .collect();
    tracing::info!(
        paths = ?paths,
        "capability overlay: additions stored in the graph and installed"
    );
    Ok(Added {
        installed: true,
        refusals: Vec::new(),
        paths,
    })
}

/// Write the overlay document to its node.
///
/// `merge_node` upserts by `(node_type, subtype, name)` and the node stands alone — no edge hangs
/// off it — so the store's merge-then-reinsert is exactly the "replace the document" this needs.
async fn store(graph: &mpsc::Sender<MemoryGraphMessage>, overlay: &Value) -> Result<(), String> {
    let now = chrono::Utc::now();
    let node = AttrNode {
        id: uuid::Uuid::new_v4().to_string(),
        node_type: VOCABULARY_NODE_TYPE.to_string(),
        subtype: Some(VOCABULARY_SUBTYPE.to_string()),
        name: NODE_NAME.to_string(),
        description: Some("capability vocabulary overlay".to_string()),
        properties: encode_props(&[(P_OVERLAY.to_string(), overlay.clone())]),
        embedding_id: None,
        created_at: now,
        updated_at: now,
        version: 1,
    };
    merge_node(graph, node).await?;
    Ok(())
}

/// Every capability path the vocabulary in force knows, flattened — the before/after reading
/// [`add`] reports its effect from.
fn known_paths() -> Vec<String> {
    crate::capability_vocabulary::categorized_paths()
        .into_iter()
        .flat_map(|(_, paths)| paths)
        .collect()
}

/// The overlay document a tool arg names, as `capabilities/add` accepts it.
///
/// The document is the args themselves when they carry `categories:`, and `{}` when they carry
/// nothing — so `{}` is "no additions", which installs the floor and refuses nothing.
pub fn additions_from_args(args: &Value) -> Result<Value, String> {
    if args.get("categories").is_some() {
        return Ok(args.clone());
    }
    match args.as_object() {
        Some(map) if map.is_empty() => Ok(json!({})),
        Some(map) => Err(format!(
            "capabilities/add: expected a `categories:` document, found {}",
            map.keys()
                .map(|key| format!("`{key}`"))
                .collect::<Vec<_>>()
                .join(", ")
        )),
        None => Err("capabilities/add: expected a `categories:` object".to_string()),
    }
}

