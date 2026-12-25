// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! **Graph-native platform-catalogue history** — versions, diff and rollback, owned by the graph.
//!
//! The catalogue entry (a board, a chip, a cross-target) is migrating from "a YAML file on disk" to
//! "a graph node", and this module is that entry's history the way
//! [`crate::subsystems::project::component_history`] is a component spec's. One
//! [`PlatformVersion`] (`node_type = "platform_version"`, `subtype = "platform_spec_version"`) is
//! appended by [`record_platform_version`] whenever an entry's content changes. It carries the
//! version number, the rendered catalogue YAML at that version, its fingerprint, a one-line
//! summary and the timestamp — **appended, never rewritten**, so the chain is the whole story of
//! the entry rather than its latest frame.
//!
//! # What a version is
//!
//! `rendered` is the entry's canonical catalogue YAML — the same document an author would see in
//! the file, with its typed fields and its capability `blocks` spliced back at top level. A diff
//! reads like a diff of that file, and a rollback can rebuild the entry from it with
//! [`Platform::parse_catalogue_yaml`] without a second store format.
//!
//! Recording an **identical** entry is a no-op: the render is idempotent and so is the history, so
//! a regenerate that changes nothing cannot grow the chain.
//!
//! # Rollback is a revert, not a reset
//!
//! [`rollback_platform`] restores an old version by recording it again as the next version.
//! Nothing is deleted: the version rolled back *from* stays in the chain, so a rollback can itself
//! be rolled back.

use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::json;
use spire_core::decision::fingerprint;
use spire_core::models::memory_graph::AttrNode;
use spire_core::subsystems::graph::memory_graph::MemoryGraphMessage;
use tokio::sync::mpsc;
use tracing::warn;

use crate::graph_io::{decode_props, encode_props, query_by_props, store_node, QUERY_LIMIT_ALL};
use crate::platform::{Platform, PlatformKind};
use crate::subsystems::project::component_history::{diff_rendered, VersionDiff};

/// `node_type` for a stored catalogue version. Distinct from the catalogue entry's own node so a
/// version is never pruned by the entry's child-pruning and never read back as part of the entry.
pub const VERSION_NODE_TYPE: &str = "platform_version";
/// `subtype` for a stored catalogue version — what a per-entry history query filters on.
pub const VERSION_SUBTYPE: &str = "platform_spec_version";

// Property keys. The store reserves `name` and `description` and silently drops a property of
// either name, so the entry rides on `platform` (its id) and the one-line summary on `summary`.
const P_PLATFORM: &str = "platform";
const P_KIND: &str = "kind";
const P_VERSION: &str = "platform_version";
const P_SUMMARY: &str = "summary";
const P_RENDERED: &str = "rendered";
const P_FINGERPRINT: &str = "fingerprint";

/// A node `description` is a label, not a document.
const MAX_SUMMARY_CHARS: usize = 160;

/// One stored revision of a catalogue entry.
///
/// `rendered` is the entry's canonical catalogue YAML at this version — the same text a person
/// would have seen in the file — so a diff reads like a diff of the file and a rollback can rebuild
/// the entry from it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlatformVersion {
    /// The version number, 1-based and strictly increasing per entry.
    pub version: u32,
    /// When this version was recorded.
    pub at: DateTime<Utc>,
    /// [`fingerprint`] of the entry's catalogue document at this version — the change detector.
    pub fingerprint: String,
    /// A one-line summary (the entry's name and kind).
    pub summary: String,
    /// The rendered catalogue YAML at this version.
    pub rendered: String,
}

// ============================================================================
// Recording
// ============================================================================

/// Append a version record for `platform`, returning its version number.
///
/// **Idempotent**: when the latest stored version already has this entry's fingerprint, nothing is
/// written and that version's number is returned. A regenerate that changes nothing must not grow
/// the chain.
pub async fn record_platform_version(
    graph: &mpsc::Sender<MemoryGraphMessage>,
    platform: &Platform,
) -> Result<u32, String> {
    let fingerprint = fingerprint_of(platform);
    let existing = versions_for(graph, &platform.id).await?;
    if let Some(latest) = existing.iter().max_by_key(|v| v.version) {
        if latest.fingerprint == fingerprint {
            return Ok(latest.version);
        }
    }
    let next = existing.iter().map(|v| v.version).max().unwrap_or(0) + 1;
    let rendered = platform.render_catalogue_yaml();
    let summary = summary_line(platform, next);
    let now = Utc::now();
    let props = encode_props(&[
        (P_PLATFORM.to_string(), json!(platform.id)),
        (P_KIND.to_string(), json!(kind_str(platform))),
        (P_VERSION.to_string(), json!(next)),
        (P_SUMMARY.to_string(), json!(summary)),
        (P_RENDERED.to_string(), json!(rendered)),
        (P_FINGERPRINT.to_string(), json!(fingerprint)),
    ]);
    let node = AttrNode {
        id: uuid::Uuid::new_v4().to_string(),
        node_type: VERSION_NODE_TYPE.to_string(),
        subtype: Some(VERSION_SUBTYPE.to_string()),
        // `{platform}::v{next}` — one prefix from the entry it belongs to, never colliding with a
        // sibling entry's chain.
        name: format!("{}::v{next}", platform.id),
        description: Some(summary),
        properties: props,
        embedding_id: None,
        created_at: now,
        updated_at: now,
        version: 1,
    };
    store_node(graph, node).await?;
    Ok(next)
}

// ============================================================================
// Reading
// ============================================================================

/// A catalogue entry's versions, **newest first**.
pub async fn list_platform_versions(
    graph: &mpsc::Sender<MemoryGraphMessage>,
    platform_id: &str,
) -> Result<Vec<PlatformVersion>, String> {
    let mut versions = versions_for(graph, platform_id).await?;
    versions.sort_by_key(|v| std::cmp::Reverse(v.version));
    Ok(versions)
}

/// Every stored version of one entry, ascending by version.
async fn versions_for(
    graph: &mpsc::Sender<MemoryGraphMessage>,
    platform_id: &str,
) -> Result<Vec<PlatformVersion>, String> {
    let nodes = query_by_props(
        graph,
        VERSION_SUBTYPE,
        &[(P_PLATFORM, platform_id)],
        QUERY_LIMIT_ALL,
    )
    .await?;
    let mut versions = Vec::with_capacity(nodes.len());
    for node in &nodes {
        match version_from_node(node) {
            Some(v) => versions.push(v),
            // A version node that lost its version/render is a lost note, not a broken history:
            // skip it and keep the rest rather than refusing the whole chain.
            None => warn!(
                "[PlatformHistory] a version node for '{platform_id}' is unreadable and was skipped"
            ),
        }
    }
    versions.sort_by_key(|v| v.version);
    Ok(versions)
}

/// One stored version node as a [`PlatformVersion`], when it carries its version and its render.
fn version_from_node(node: &AttrNode) -> Option<PlatformVersion> {
    let props = decode_props(&node.properties);
    let get = |key: &str| props.iter().find(|(k, _)| k == key).map(|(_, v)| v);
    let version = get(P_VERSION).and_then(|v| v.as_u64())? as u32;
    let rendered = get(P_RENDERED).and_then(|v| v.as_str())?.to_string();
    let fingerprint = get(P_FINGERPRINT)
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let summary = get(P_SUMMARY)
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    Some(PlatformVersion {
        version,
        at: node.created_at,
        fingerprint,
        summary,
        rendered,
    })
}

// ============================================================================
// Diff
// ============================================================================

/// The changed lines between two versions of a catalogue entry.
///
/// `Err` when the entry has no such version — a caller asking to diff two numbers that were never
/// stored is told which one is missing rather than handed an empty diff.
pub async fn diff_platform_versions(
    graph: &mpsc::Sender<MemoryGraphMessage>,
    platform_id: &str,
    from: u32,
    to: u32,
) -> Result<VersionDiff, String> {
    let versions = versions_for(graph, platform_id).await?;
    let find = |which: u32| -> Result<&PlatformVersion, String> {
        versions
            .iter()
            .find(|v| v.version == which)
            .ok_or_else(|| format!("'{platform_id}' has no version {which} to diff"))
    };
    let a = find(from)?;
    let b = find(to)?;
    Ok(diff_rendered(from, to, &a.rendered, &b.rendered))
}

// ============================================================================
// Rollback
// ============================================================================

/// Restore `target_version` of a catalogue entry **as the next version** — a revert, not a reset.
///
/// The target's rendered catalogue YAML is parsed back into a [`Platform`] (blocks included) and
/// recorded again. Because recording appends a version, the version rolled back *from* stays in the
/// chain and a rollback can itself be undone. The caller renders whatever projection it wants (an
/// export file, the listing) from the returned entry; this function keeps to the graph.
pub async fn rollback_platform(
    graph: &mpsc::Sender<MemoryGraphMessage>,
    platform_id: &str,
    target_version: u32,
) -> Result<Platform, String> {
    let versions = versions_for(graph, platform_id).await?;
    let target = versions
        .into_iter()
        .find(|v| v.version == target_version)
        .ok_or_else(|| {
            format!("'{platform_id}' has no version {target_version} to roll back to")
        })?;
    let mut platform = Platform::parse_catalogue_yaml(&target.rendered).map_err(|e| {
        format!("version {target_version} of '{platform_id}' cannot be restored: {e}")
    })?;
    // The id is the entry's identity; a restored copy that spells it differently is the same entry,
    // so the id the history is keyed on wins.
    platform.id = platform_id.to_string();
    record_platform_version(graph, &platform).await?;
    Ok(platform)
}

// ============================================================================
// Helpers
// ============================================================================

/// The change detector: a fingerprint of the entry's **catalogue document** — typed fields with the
/// capability blocks spliced back in — so a change to a block or a hint's provenance changes it just
/// as a change to a typed field does.
fn fingerprint_of(platform: &Platform) -> String {
    fingerprint(&platform.to_catalogue_doc())
}

/// The entry's kind as the graph records it (`board` / `chip`).
fn kind_str(platform: &Platform) -> &'static str {
    match platform.kind() {
        PlatformKind::Board => "board",
        PlatformKind::Chip => "chip",
    }
}

/// The node `description` for a version: the entry's name and kind, capped, or a neutral
/// `{id} v{n}` when the entry has no name.
fn summary_line(platform: &Platform, version: u32) -> String {
    let kind = kind_str(platform);
    let name = platform.name.trim();
    let base = if name.is_empty() {
        format!("{} ({kind}) v{version}", platform.id)
    } else {
        format!("{name} ({kind}) v{version}")
    };
    if base.chars().count() <= MAX_SUMMARY_CHARS {
        return base;
    }
    let mut out: String = base.chars().take(MAX_SUMMARY_CHARS).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::{PlatformArchitecture, PlatformSysroot, PlatformToolchain};
    use spire_core::actors::Actor;
    use spire_core::subsystems::graph::memory_graph::MemoryGraphActor;
    use tokio::sync::oneshot;

    /// A real `MemoryGraphActor` over a fresh in-memory store, so the version round-trip is the
    /// real one (`StoreAttrNode` / `QueryAttrNodesWhere`), not a stand-in.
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

    fn board() -> Platform {
        Platform {
            id: "m5stack-core-s3".into(),
            name: "M5Stack Core S3".into(),
            os: "esp-idf".into(),
            architecture: PlatformArchitecture::default(),
            toolchain: PlatformToolchain::default(),
            sysroot: PlatformSysroot::default(),
            device: None,
            family: Some("esp32".into()),
            chip: Some("esp32s3".into()),
            bsp: Some("m5stack_core_s3".into()),
            image: None,
            library_hints: Some(vec![crate::platform::LibraryHint {
                text: "the board's own notes".into(),
                source: Some("https://example.invalid/wiki".into()),
                confirmed: true,
            }]),
            provenance: None,
            blocks: Some(json!({
                "pins": { "i2c": { "sda": "GPIO7", "scl": "GPIO8" } },
                "realized": { "media": { "camera": { "interface": "mipi-csi" } } }
            })),
        }
    }

    /// Distinct content appends versions in order; an identical re-store does **not** grow the chain.
    #[tokio::test]
    async fn distinct_entries_append_versions_and_an_identical_re_store_does_not() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let graph = fresh_graph(tmp.path()).await;

        let v1 = record_platform_version(&graph, &board())
            .await
            .expect("record v1");
        assert_eq!(v1, 1);

        let same = record_platform_version(&graph, &board())
            .await
            .expect("record the same entry again");
        assert_eq!(same, 1, "an identical re-store must not append a version");

        let mut edited = board();
        edited.library_hints = Some(vec![crate::platform::LibraryHint {
            text: "the board's own notes, revised".into(),
            source: None,
            confirmed: false,
        }]);
        let v2 = record_platform_version(&graph, &edited)
            .await
            .expect("record v2");
        assert_eq!(v2, 2);

        let versions = list_platform_versions(&graph, "m5stack-core-s3")
            .await
            .expect("list");
        assert_eq!(
            versions.iter().map(|v| v.version).collect::<Vec<_>>(),
            vec![2, 1],
            "newest first"
        );
        assert_eq!(
            versions[0].rendered,
            edited.render_catalogue_yaml(),
            "the newest render is the current entry's projection"
        );
        assert_ne!(
            versions[0].fingerprint, versions[1].fingerprint,
            "an edited entry fingerprints differently"
        );
    }

    /// The whole entry is versioned: a change confined to a **capability block** — which the flat
    /// property map cannot hold and the old YAML reader re-parsed separately — is a version change
    /// and survives a rollback.
    #[tokio::test]
    async fn capability_blocks_are_versioned_and_survive_rollback() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let graph = fresh_graph(tmp.path()).await;

        let v1 = record_platform_version(&graph, &board())
            .await
            .expect("record v1");
        let mut edited = board();
        edited.blocks = Some(json!({
            "pins": { "i2c": { "sda": "GPIO7", "scl": "GPIO9" } }
        }));
        let v2 = record_platform_version(&graph, &edited)
            .await
            .expect("record v2");
        assert_ne!(v1, v2, "a block change is a version change");

        let restored = rollback_platform(&graph, "m5stack-core-s3", v1)
            .await
            .expect("rollback to v1");
        assert_eq!(
            restored.blocks,
            board().blocks,
            "the rolled-back entry carries the block content of v1"
        );

        let versions = list_platform_versions(&graph, "m5stack-core-s3")
            .await
            .expect("list");
        assert_eq!(
            versions.len(),
            3,
            "the rollback appended a version rather than rewriting history"
        );
    }

    /// A diff reports only the lines that changed, and a rollback reverts to the old content as the
    /// next version.
    #[tokio::test]
    async fn diff_and_rollback_revert_as_the_next_version() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let graph = fresh_graph(tmp.path()).await;

        record_platform_version(&graph, &board())
            .await
            .expect("record v1");
        let mut edited = board();
        edited.library_hints = Some(vec![crate::platform::LibraryHint {
            text: "the board's own notes, revised".into(),
            source: None,
            confirmed: false,
        }]);
        record_platform_version(&graph, &edited)
            .await
            .expect("record v2");

        let diff = diff_platform_versions(&graph, "m5stack-core-s3", 1, 2)
            .await
            .expect("diff");
        assert!(!diff.is_empty(), "the edited line must show");
        assert!(
            diff.lines.iter().any(|l| l.text.contains("revised")),
            "the added line is the revised hint: {diff:?}"
        );

        let restored = rollback_platform(&graph, "m5stack-core-s3", 1)
            .await
            .expect("rollback");
        assert_eq!(
            restored.library_hints.as_deref(),
            board().library_hints.as_deref(),
            "the rolled-back entry is v1's content, hint origins included"
        );
        let versions = list_platform_versions(&graph, "m5stack-core-s3")
            .await
            .expect("list");
        assert_eq!(versions[0].version, 3, "rollback appended the next version");

        let missing = diff_platform_versions(&graph, "m5stack-core-s3", 1, 99).await;
        assert!(
            missing.is_err(),
            "diffing a version that was never stored is an error"
        );
    }

    /// Two entries keep two histories: one entry's versions never answer for another's.
    #[tokio::test]
    async fn one_entrys_versions_are_not_anothers() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let graph = fresh_graph(tmp.path()).await;
        record_platform_version(&graph, &board())
            .await
            .expect("record the board");

        let other = Platform {
            id: "esp32s3".into(),
            name: "ESP32-S3".into(),
            os: "esp-idf".into(),
            architecture: PlatformArchitecture::default(),
            toolchain: PlatformToolchain::default(),
            sysroot: PlatformSysroot::default(),
            device: None,
            family: Some("esp32".into()),
            chip: None,
            bsp: None,
            image: None,
            library_hints: None,
            provenance: None,
            blocks: Some(json!({ "capabilities": { "radio": { "wifi": {} } } })),
        };
        record_platform_version(&graph, &other)
            .await
            .expect("record the chip");

        let chip = list_platform_versions(&graph, "esp32s3")
            .await
            .expect("list chip");
        assert_eq!(chip.len(), 1, "the chip has only its own version");
        assert!(chip[0].summary.contains("chip"), "{}", chip[0].summary);
    }
}
