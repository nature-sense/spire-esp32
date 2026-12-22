// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! **Graph-native component-spec history** — versions, diff and rollback, all owned by the graph.
//!
//! The graph is the single source of truth for a component's spec; `SPIRE.component.yaml` is a
//! regenerated projection. That means the history a person used to get from editing the file — what
//! did this spec look like yesterday, what changed between the two, put it back — has to be the
//! graph's own, or the file would quietly become a version-control peer again.
//!
//! # What a version is
//!
//! One [`ComponentVersion`] (`node_type = "idf_component_version"`, `subtype = "spec_version"`) is
//! appended by [`record_component_version`], which [`super::component_persist::store_component_spec`]
//! calls on every store. It carries the version number, the rendered `SPIRE.component.yaml` at that
//! version, its fingerprint, a one-line summary and the timestamp — **appended, never rewritten**, so
//! the chain is the whole story of the spec rather than its latest frame.
//!
//! Recording an **identical** spec is a no-op: the render is idempotent and so is the history. That
//! matters because Phase 2 replaces "the file drifted, refuse the repair" with "the file is stale,
//! regenerate it"; an idempotent regenerate must not grow the chain every time it runs.
//!
//! The anchor's own `rendered` property only holds the *current* projection, and the store's
//! `merge_node` that keeps it is a delete-and-reinsert — so the anchor cannot answer "what did this
//! look like before". The version records are what does, and because they are their own node type
//! they are never pruned by the spec's child-pruning or overwritten by a re-store.
//!
//! # Rollback is a revert, not a reset
//!
//! [`rollback_component_spec`] restores an old version by **re-storing and re-deciding it as the next
//! version**. Nothing is deleted: the version you rolled back *from* stays in the chain, so a rollback
//! can itself be rolled back. That is the same "append, do not rewrite" rule the edit history follows.

use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::json;
use spire_core::models::memory_graph::AttrNode;
use spire_core::subsystems::graph::memory_graph::MemoryGraphMessage;
use tokio::sync::mpsc;
use tracing::warn;

use super::component_spec::{self, ComponentSpec};
use super::decision;
use crate::build::idf_projects::ident_of;
use crate::graph_io::{
    decode_props, encode_props, mem_name, query_by_props, store_node, QUERY_LIMIT_ALL,
};

/// `node_type` for a stored spec version. Distinct from the spec's own `idf_component` nodes so a
/// version is never pruned by the spec's child-pruning and never read back as part of the spec.
pub const VERSION_NODE_TYPE: &str = "idf_component_version";
/// `subtype` for a stored spec version — what a per-component history query filters on.
pub const VERSION_SUBTYPE: &str = "spec_version";

// Property keys. The store reserves `name` and `description` (BASE_KEYS) and silently drops a
// property of either name, so the component rides on `component` (the key the edit history already
// uses) and the one-line summary on `summary`.
const P_COMPONENT: &str = "component";
const P_LIBRARY: &str = "library";
const P_SPEC_VERSION: &str = "spec_version";
const P_SUMMARY: &str = "summary";
const P_RENDERED: &str = "rendered";
const P_FINGERPRINT: &str = "fingerprint";

/// A node `description` is a label, not a document.
const MAX_DESCRIPTION_CHARS: usize = 160;

/// One stored revision of a component's spec.
///
/// `rendered` is the `SPIRE.component.yaml` projection at this version — the same text a person
/// would have seen in the file — so a diff reads like a diff of the file, and a rollback can rebuild
/// the spec from it without a second store format.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ComponentVersion {
    /// The version number, 1-based and strictly increasing per component.
    pub version: u32,
    /// When this version was recorded.
    pub at: DateTime<Utc>,
    /// [`decision::fingerprint`] of the spec at this version — the change detector.
    pub fingerprint: String,
    /// A one-line summary (the spec's description's first line).
    pub summary: String,
    /// The rendered `SPIRE.component.yaml` at this version.
    pub rendered: String,
}

/// Which way a line moved between two versions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffKind {
    /// A line the later version adds.
    Added,
    /// A line the earlier version had and the later one does not.
    Removed,
}

/// One changed line of a version diff.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DiffLine {
    pub kind: DiffKind,
    pub text: String,
}

/// The changed lines between two versions of a component's spec.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct VersionDiff {
    pub from: u32,
    pub to: u32,
    /// Only the lines that differ — unaffected lines are omitted.
    pub lines: Vec<DiffLine>,
}

impl VersionDiff {
    /// Whether the two versions render identically.
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }
}

// ============================================================================
// Recording
// ============================================================================

/// Append a version record for `spec`, returning its version number.
///
/// **Idempotent**: when the latest stored version already has this spec's fingerprint, nothing is
/// written and that version's number is returned. A regenerate that changes nothing must not grow
/// the chain.
///
/// [`super::component_persist::store_component_spec`] calls this; a caller that records directly
/// (a repair, a backfill) gets the same append-only behaviour. The returned number is the one now
/// standing for this content, whether it was created here or already existed.
pub async fn record_component_version(
    graph: &mpsc::Sender<MemoryGraphMessage>,
    library: &str,
    spec: &ComponentSpec,
) -> Result<u32, String> {
    let ident = ident_of(&spec.name);
    let fingerprint = decision::fingerprint(spec);
    let existing = versions_for(graph, library, &ident).await?;
    if let Some(latest) = existing.iter().max_by_key(|v| v.version) {
        if latest.fingerprint == fingerprint {
            return Ok(latest.version);
        }
    }
    let next = existing.iter().map(|v| v.version).max().unwrap_or(0) + 1;
    let rendered = component_spec::render_yaml(spec);
    let now = Utc::now();
    let props = encode_props(&[
        (P_COMPONENT.to_string(), json!(ident)),
        (P_LIBRARY.to_string(), json!(library)),
        (P_SPEC_VERSION.to_string(), json!(next)),
        (P_SUMMARY.to_string(), json!(spec.description)),
        (P_RENDERED.to_string(), json!(rendered)),
        (P_FINGERPRINT.to_string(), json!(fingerprint)),
    ]);
    let node = AttrNode {
        id: uuid::Uuid::new_v4().to_string(),
        node_type: VERSION_NODE_TYPE.to_string(),
        subtype: Some(VERSION_SUBTYPE.to_string()),
        // `{library}::{component}::v{next}` — mirrors the edit history's scoped naming, so a version
        // node is one prefix from the component it belongs to and cannot collide across libraries.
        name: format!("{}::v{next}", mem_name(library, &ident)),
        description: Some(summary_line(&spec.description, &ident, next)),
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

/// A component's versions, **newest first**.
pub async fn list_component_versions(
    graph: &mpsc::Sender<MemoryGraphMessage>,
    library: &str,
    name: &str,
) -> Result<Vec<ComponentVersion>, String> {
    let ident = ident_of(name);
    let mut versions = versions_for(graph, library, &ident).await?;
    versions.sort_by_key(|v| std::cmp::Reverse(v.version));
    Ok(versions)
}

/// Every stored version of one component, ascending by version.
///
/// Scoped by **both** the component and the library — two libraries can each have an `sps30` that
/// are different code, and their histories must not mix.
async fn versions_for(
    graph: &mpsc::Sender<MemoryGraphMessage>,
    library: &str,
    ident: &str,
) -> Result<Vec<ComponentVersion>, String> {
    let nodes = query_by_props(
        graph,
        VERSION_SUBTYPE,
        &[(P_COMPONENT, ident), (P_LIBRARY, library)],
        QUERY_LIMIT_ALL,
    )
    .await?;
    let mut versions = Vec::with_capacity(nodes.len());
    for node in &nodes {
        match version_from_node(node) {
            Some(v) => versions.push(v),
            // A version node that lost its version/render is a lost note, not a broken history: skip
            // it and keep the rest rather than refusing the whole chain.
            None => warn!(
                "[ComponentHistory] a version node for '{library}::{ident}' is unreadable and was skipped"
            ),
        }
    }
    versions.sort_by_key(|v| v.version);
    Ok(versions)
}

/// One stored version node as a [`ComponentVersion`], when it carries its version and its render.
fn version_from_node(node: &AttrNode) -> Option<ComponentVersion> {
    let props = decode_props(&node.properties);
    let get = |key: &str| props.iter().find(|(k, _)| k == key).map(|(_, v)| v);
    let version = get(P_SPEC_VERSION).and_then(|v| v.as_u64())? as u32;
    let rendered = get(P_RENDERED).and_then(|v| v.as_str())?.to_string();
    let fingerprint = get(P_FINGERPRINT)
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let summary = get(P_SUMMARY)
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    Some(ComponentVersion {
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

/// The changed lines between two versions of a component's spec.
///
/// `Err` when the component has no such version — a caller asking to diff two numbers that were
/// never stored is told which one is missing rather than handed an empty diff.
pub async fn diff_component_versions(
    graph: &mpsc::Sender<MemoryGraphMessage>,
    library: &str,
    name: &str,
    from: u32,
    to: u32,
) -> Result<VersionDiff, String> {
    let ident = ident_of(name);
    let versions = versions_for(graph, library, &ident).await?;
    let find = |which: u32| -> Result<&ComponentVersion, String> {
        versions
            .iter()
            .find(|v| v.version == which)
            .ok_or_else(|| format!("'{library}::{ident}' has no version {which} to diff"))
    };
    let a = find(from)?;
    let b = find(to)?;
    Ok(diff_rendered(from, to, &a.rendered, &b.rendered))
}

/// A line diff of two rendered projections — pure, so a test needs no graph.
///
/// A longest-common-subsequence diff over the `lines()` of both, reporting only the changed lines
/// (removed first, then added within a hunk). The rendered YAML is small and line-oriented, so there
/// is no need for a diff dependency.
pub fn diff_rendered(from: u32, to: u32, before: &str, after: &str) -> VersionDiff {
    let a: Vec<&str> = before.lines().collect();
    let b: Vec<&str> = after.lines().collect();
    VersionDiff {
        from,
        to,
        lines: lcs_diff(&a, &b),
    }
}

/// Longest-common-subsequence line diff: removed lines first, then added, within each hunk.
fn lcs_diff(a: &[&str], b: &[&str]) -> Vec<DiffLine> {
    let n = a.len();
    let m = b.len();
    // dp[i][j] = length of the LCS of a[i..] and b[j..].
    let mut dp = vec![vec![0u32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i][j] = if a[i] == b[j] {
                dp[i + 1][j + 1] + 1
            } else {
                dp[i + 1][j].max(dp[i][j + 1])
            };
        }
    }

    let mut out = Vec::new();
    let (mut i, mut j) = (0usize, 0usize);
    while i < n && j < m {
        if a[i] == b[j] {
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            out.push(DiffLine {
                kind: DiffKind::Removed,
                text: a[i].to_string(),
            });
            i += 1;
        } else {
            out.push(DiffLine {
                kind: DiffKind::Added,
                text: b[j].to_string(),
            });
            j += 1;
        }
    }
    while i < n {
        out.push(DiffLine {
            kind: DiffKind::Removed,
            text: a[i].to_string(),
        });
        i += 1;
    }
    while j < m {
        out.push(DiffLine {
            kind: DiffKind::Added,
            text: b[j].to_string(),
        });
        j += 1;
    }
    out
}

// ============================================================================
// Rollback
// ============================================================================

/// Restore `target_version` of a component's spec **as the next version** — a revert, not a reset.
///
/// The target's rendered projection is parsed back into a [`ComponentSpec`], re-stored and re-decided
/// through `source`. Because the store appends a version, the version rolled back *from* stays in
/// the chain and a rollback can itself be undone. The caller renders the file from the returned spec
/// if it wants the projection to follow; this function keeps to the graph.
pub async fn rollback_component_spec(
    graph: &mpsc::Sender<MemoryGraphMessage>,
    library: &str,
    name: &str,
    target_version: u32,
    source: component_spec::ComponentSource,
) -> Result<ComponentSpec, String> {
    let ident = ident_of(name);
    let versions = versions_for(graph, library, &ident).await?;
    let target = versions
        .into_iter()
        .find(|v| v.version == target_version)
        .ok_or_else(|| {
            format!("'{library}::{ident}' has no version {target_version} to roll back to")
        })?;
    let mut spec = component_spec::parse_yaml(&target.rendered).map_err(|e| {
        format!("version {target_version} of '{library}::{ident}' cannot be restored: {e}")
    })?;
    // The directory is the component's identity; a restored copy that names it differently in case or
    // punctuation is the same component, so the tree's spelling wins (the same rule the fallback
    // read applies).
    spec.name = ident;
    super::component_persist::store_component_spec(graph, library, &spec).await?;
    super::component_persist::decide_component_spec(graph, library, &spec, source).await?;
    Ok(spec)
}

/// The node `description` for a version: the first non-empty line of the spec's description, capped,
/// or a neutral `{component} v{n}` when the spec has no prose yet.
fn summary_line(description: &str, ident: &str, version: u32) -> String {
    let line = description
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    if line.is_empty() {
        return format!("{ident} v{version}");
    }
    if line.chars().count() <= MAX_DESCRIPTION_CHARS {
        return line.to_string();
    }
    let mut out: String = line.chars().take(MAX_DESCRIPTION_CHARS).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build::idf_projects::ComponentKind;
    use crate::subsystems::project::component_persist::load_component_spec;
    use crate::subsystems::project::component_spec::{ComponentDevice, FactRef};
    use spire_core::actors::Actor;
    use spire_core::subsystems::graph::memory_graph::MemoryGraphActor;
    use tokio::sync::oneshot;

    /// A real `MemoryGraphActor` over a fresh in-memory store, so the version round-trip is the real
    /// one (`StoreAttrNode` / `QueryAttrNodesWhere`), not a stand-in.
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

    fn sps30() -> ComponentSpec {
        ComponentSpec {
            name: "sps30".to_string(),
            kind: ComponentKind::Driver,
            description: "Read PM2.5 from the SPS30 over I2C.".to_string(),
            invariants: vec!["a failed checksum is a reading, not an exception".to_string()],
            device: Some(ComponentDevice {
                part: "sps30".to_string(),
                bus: "i2c".to_string(),
                address: Some("0x69".to_string()),
            }),
            provides: vec!["sensing.particulate".to_string()],
            facts: vec![FactRef {
                corpus: "device-facts".to_string(),
                source: "sps30.md".to_string(),
            }],
            kconfig: Vec::new(),
            seam: None,
            host_test_requires: Vec::new(),
        }
    }

    /// Distinct content appends versions in order; an identical re-store does **not** grow the chain
    /// (the idempotent regenerate the projection rule relies on).
    #[tokio::test]
    async fn distinct_stores_append_versions_and_an_identical_re_store_does_not() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let graph = fresh_graph(tmp.path()).await;

        let v1 = record_component_version(&graph, "spire-idf", &sps30())
            .await
            .expect("record v1");
        assert_eq!(v1, 1);

        // The same spec again: idempotent, no new version.
        let same = record_component_version(&graph, "spire-idf", &sps30())
            .await
            .expect("record the same spec");
        assert_eq!(same, 1, "an identical re-store must not append a version");

        let mut edited = sps30();
        edited.description = "Read PM2.5 and PM10 from the SPS30.".to_string();
        let v2 = record_component_version(&graph, "spire-idf", &edited)
            .await
            .expect("record v2");
        assert_eq!(v2, 2);

        let versions = list_component_versions(&graph, "spire-idf", "sps30")
            .await
            .expect("list");
        let numbers: Vec<u32> = versions.iter().map(|v| v.version).collect();
        assert_eq!(numbers, vec![2, 1], "newest first");
        assert_eq!(
            versions[0].rendered,
            component_spec::render_yaml(&edited),
            "the newest version's render is the current spec's projection"
        );
        assert!(
            versions[0].summary.contains("Read PM2.5 and PM10"),
            "summary: {}",
            versions[0].summary
        );
        assert_ne!(
            versions[0].fingerprint, versions[1].fingerprint,
            "an edited spec fingerprints differently"
        );
    }

    /// Two libraries that both have an `sps30` keep two histories — the scope is the pair.
    #[tokio::test]
    async fn one_librarys_versions_are_not_anothers() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let graph = fresh_graph(tmp.path()).await;
        record_component_version(&graph, "lib-a", &sps30())
            .await
            .expect("record in lib-a");
        let mut other = sps30();
        other.description = "The lib-b SPS30.".to_string();
        record_component_version(&graph, "lib-b", &other)
            .await
            .expect("record in lib-b");

        let a = list_component_versions(&graph, "lib-a", "sps30")
            .await
            .expect("list lib-a");
        assert_eq!(a.len(), 1, "lib-a has only its own version: {a:#?}");
        assert!(a[0].summary.contains("over I2C"), "{a:#?}");
    }

    /// A diff reports only the lines that changed — the old description removed, the new one added,
    /// and nothing else.
    #[tokio::test]
    async fn diffing_two_versions_reports_only_the_changed_lines() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let graph = fresh_graph(tmp.path()).await;
        record_component_version(&graph, "spire-idf", &sps30())
            .await
            .expect("record v1");
        let mut edited = sps30();
        edited.description = "Read PM2.5 and PM10 from the SPS30.".to_string();
        record_component_version(&graph, "spire-idf", &edited)
            .await
            .expect("record v2");

        let diff = diff_component_versions(&graph, "spire-idf", "sps30", 1, 2)
            .await
            .expect("diff");
        assert!(!diff.is_empty());
        assert_eq!(diff.from, 1);
        assert_eq!(diff.to, 2);
        assert!(
            diff.lines.iter().any(|l| l.kind == DiffKind::Removed
                && l.text.contains("Read PM2.5 from the SPS30 over I2C.")),
            "the old description is removed: {diff:#?}"
        );
        assert!(
            diff.lines.iter().any(|l| l.kind == DiffKind::Added
                && l.text.contains("Read PM2.5 and PM10 from the SPS30.")),
            "the new description is added: {diff:#?}"
        );
        // Unchanged lines (e.g. the kind) are omitted.
        assert!(
            diff.lines
                .iter()
                .all(|l| !l.text.trim().is_empty() && !l.text.contains("kind:")),
            "only changed lines are reported: {diff:#?}"
        );
    }

    /// Diffing a version against itself, and a pure add/remove hunk, are each pinned directly on the
    /// line diff.
    #[test]
    fn a_diff_of_identical_renders_is_empty_and_a_hunk_orders_removals_first() {
        let text = "name: sps30\nkind: driver\n";
        assert!(diff_rendered(1, 1, text, text).is_empty());
        let d = diff_rendered(1, 2, "a\nb\n", "a\nc\nd\n");
        let shown: Vec<(DiffKind, &str)> =
            d.lines.iter().map(|l| (l.kind, l.text.as_str())).collect();
        assert_eq!(
            shown,
            vec![
                (DiffKind::Removed, "b"),
                (DiffKind::Added, "c"),
                (DiffKind::Added, "d"),
            ],
            "the shared 'a' is omitted; within the hunk the removal precedes the additions"
        );
    }

    /// A diff naming a version that was never stored is refused, naming the missing version.
    #[tokio::test]
    async fn diffing_an_absent_version_is_refused() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let graph = fresh_graph(tmp.path()).await;
        record_component_version(&graph, "spire-idf", &sps30())
            .await
            .expect("record v1");
        let err = diff_component_versions(&graph, "spire-idf", "sps30", 1, 9)
            .await
            .expect_err("version 9 does not exist");
        assert!(err.contains("no version 9"), "{err}");
    }

    /// Rollback restores the old spec as the **next** version, keeping the version it came from — a
    /// revert, not a reset.
    #[tokio::test]
    async fn a_rollback_restores_the_old_spec_as_a_new_version_and_keeps_the_history() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let graph = fresh_graph(tmp.path()).await;

        let original = sps30();
        record_component_version(&graph, "spire-idf", &original)
            .await
            .expect("record v1");
        let mut edited = sps30();
        edited.description = "The edited description.".to_string();
        record_component_version(&graph, "spire-idf", &edited)
            .await
            .expect("record v2");

        let restored = rollback_component_spec(
            &graph,
            "spire-idf",
            "sps30",
            1,
            component_spec::ComponentSource::Stated,
        )
        .await
        .expect("roll back to v1");
        assert_eq!(
            restored, original,
            "the rolled-back spec is the v1 contract"
        );
        assert_eq!(
            load_component_spec(&graph, "spire-idf", "sps30").await,
            Ok(Some(original.clone())),
            "the graph now holds the restored spec"
        );

        let versions = list_component_versions(&graph, "spire-idf", "sps30")
            .await
            .expect("list");
        let numbers: Vec<u32> = versions.iter().map(|v| v.version).collect();
        assert_eq!(
            numbers,
            vec![3, 2, 1],
            "rollback appended v3; v2 (the one rolled back from) is still there"
        );
        assert_eq!(
            versions[0].fingerprint, versions[2].fingerprint,
            "v3 restores v1's content"
        );
        assert_ne!(
            versions[0].fingerprint, versions[1].fingerprint,
            "v3 is a new version over the edited v2, not a deletion of it"
        );
    }

    /// Rolling back to a version that was never stored is refused by name.
    #[tokio::test]
    async fn rolling_back_to_an_absent_version_is_refused() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let graph = fresh_graph(tmp.path()).await;
        record_component_version(&graph, "spire-idf", &sps30())
            .await
            .expect("record v1");
        let err = rollback_component_spec(
            &graph,
            "spire-idf",
            "sps30",
            4,
            component_spec::ComponentSource::Stated,
        )
        .await
        .expect_err("version 4 does not exist");
        assert!(err.contains("no version 4"), "{err}");
    }
}
