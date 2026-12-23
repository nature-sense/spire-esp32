// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! **Graph-native composition history** — versions, diff and rollback of a project's design.
//!
//! The composition pair runs the other way round from the component pair
//! (`docs/graph-single-source-of-truth-plan.md`, Phases 1–4). A component's graph is the record and
//! `SPIRE.component.yaml` a regenerated projection; a **composition's** file is the record on purpose —
//! a person writes `composition.spire`, comments and all, and every door's rule is that a design
//! changes by editing that file. The copies round it are the derived half: `SPIRE.application.json` is
//! rewritten from the parse whenever it disagrees
//! ([`read_application_and_sync_record`](crate::build::idf_projects::read_application_and_sync_record)),
//! and the graph's decomposition is stored from the same spec ([`super::composition_persist`]).
//!
//! What that leaves the graph to own is what a file on disk cannot hold durably: **the chain of what
//! the design stated**. The anchor carries the current render, and the store's `merge_node` that keeps
//! it (and every decomposed node) is a delete-and-reinsert, so the graph could not answer "what did
//! this project's design say before the edit?" — nor could a rollback put an older one back.
//!
//! # What a version is
//!
//! One [`CompositionVersion`] (`node_type = "idf_composition_version"`, `subtype = "composition_version"`)
//! is appended by [`record_composition_version`], which
//! [`super::composition_persist::store_composition_graph`] calls on every store. It carries the version
//! number, the rendered `composition.spire` at that version
//! ([`render_composition`](crate::build::idf_projects::render_composition)), its fingerprint, a one-line
//! summary and the timestamp — **appended, never rewritten**, so the chain is the whole story of the
//! design rather than its latest frame.
//!
//! The fingerprint is [`decision::fingerprint`] of the spec — the same call a `DesignRecord`'s
//! `Decision` fingerprints with, so a version's fingerprint can be compared with the one the design
//! record ratifies: a rollback to the version a decision was taken on reads fresh again.
//!
//! Recording an **identical** design is a no-op: the render is idempotent and so is the history. That
//! matters because a scaffold re-stores the design the tree already carries, and an idempotent store
//! must not grow the chain every time it runs.
//!
//! Version records are their own node type so the composition's own reader never sees them:
//! [`load_composition_graph`](super::composition_persist::load_composition_graph) walks
//! `node_type = "idf_composition"` children, and a version is not one of them.
//!
//! # Rollback is a revert, not a reset
//!
//! [`rollback_composition`] restores an old version by **re-storing it as the next version**. Nothing is
//! deleted: the version rolled back *from* stays in the chain, so a rollback can itself be rolled back —
//! the same "append, do not rewrite" rule the component history and the edit history follow. The file is
//! not written here: `composition.spire` stays the person's, and a caller that wants the projection to
//! follow renders the returned spec.

use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::json;
use spire_core::models::memory_graph::AttrNode;
use spire_core::subsystems::graph::memory_graph::MemoryGraphMessage;
use tokio::sync::mpsc;
use tracing::warn;

use super::composition_graph::{decompose, ROOT};
use super::decision;
use crate::build::application_spec::{parse_composition, ApplicationSpec};
use crate::build::idf_projects::render_composition;
use crate::graph_io::{
    decode_props, encode_props, mem_name, query_by_props, store_node, QUERY_LIMIT_ALL,
};

/// The one-line diff is the same for every rendered projection, so it is shared with the component
/// history rather than written a second time.
pub use super::component_history::{diff_rendered, DiffKind, DiffLine, VersionDiff};

/// `node_type` for a stored composition version. Distinct from the composition's own
/// [`MG_NODE_TYPE`](super::composition_persist::MG_NODE_TYPE) so a version is never read back as part of
/// the design and never upserted by a re-store.
pub const VERSION_NODE_TYPE: &str = "idf_composition_version";
/// `subtype` for a stored composition version — what a per-project history query filters on.
pub const VERSION_SUBTYPE: &str = "composition_version";

// Property keys. The store reserves `name` and `description` (BASE_KEYS) and silently drops a property
// of either name, so the project rides on `project` and the one-line summary on `summary`.
const P_PROJECT: &str = "project";
const P_COMPOSITION_VERSION: &str = "composition_version";
const P_SUMMARY: &str = "summary";
const P_RENDERED: &str = "rendered";
const P_FINGERPRINT: &str = "fingerprint";

/// A node `description` is a label, not a document.
const MAX_DESCRIPTION_CHARS: usize = 160;

/// One stored version of a project's design.
///
/// `rendered` is the `composition.spire` projection at this version — the YAML `render_composition`
/// produces — so a diff reads like a diff of the file and a rollback can rebuild the spec from it
/// with no second store format.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CompositionVersion {
    /// The version number, 1-based and strictly increasing per project.
    pub version: u32,
    /// When this version was recorded.
    pub at: DateTime<Utc>,
    /// [`decision::fingerprint`] of the spec at this version — the change detector, and the value a
    /// design record's decision carries for the design it ratified.
    pub fingerprint: String,
    /// A one-line summary (the design's description's first line, or `{project} v{n}` when it has none).
    pub summary: String,
    /// The rendered `composition.spire` at this version.
    pub rendered: String,
}

// ============================================================================
// Recording
// ============================================================================

/// Append a version record for `spec`, returning its version number.
///
/// **Idempotent**: when the latest stored version already has this spec's fingerprint, nothing is
/// written and that version's number is returned. A re-store that changes nothing must not grow the
/// chain.
///
/// [`super::composition_persist::store_composition_graph`] calls this; a caller that records directly
/// gets the same append-only behaviour. The returned number is the one now standing for this content,
/// whether it was created here or already existed.
pub async fn record_composition_version(
    graph: &mpsc::Sender<MemoryGraphMessage>,
    project_name: &str,
    spec: &ApplicationSpec,
) -> Result<u32, String> {
    let fingerprint = decision::fingerprint(spec);
    let existing = versions_for(graph, project_name).await?;
    if let Some(latest) = existing.iter().max_by_key(|v| v.version) {
        if latest.fingerprint == fingerprint {
            return Ok(latest.version);
        }
    }
    let next = existing.iter().map(|v| v.version).max().unwrap_or(0) + 1;
    let rendered = render_composition(spec)?;
    let summary = summary_line(&spec.description, project_name, next);
    let now = Utc::now();
    let props = encode_props(&[
        (P_PROJECT.to_string(), json!(project_name)),
        (P_COMPOSITION_VERSION.to_string(), json!(next)),
        (P_SUMMARY.to_string(), json!(summary)),
        (P_RENDERED.to_string(), json!(rendered)),
        (P_FINGERPRINT.to_string(), json!(fingerprint)),
    ]);
    let node = AttrNode {
        id: uuid::Uuid::new_v4().to_string(),
        node_type: VERSION_NODE_TYPE.to_string(),
        subtype: Some(VERSION_SUBTYPE.to_string()),
        // `{project}::composition::v{next}` — one prefix from the anchor the design hangs off, so the
        // chain is findable by name as well as by property and cannot collide across projects.
        name: format!("{}::v{next}", mem_name(project_name, ROOT)),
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

/// A project's composition versions, **newest first**.
pub async fn list_composition_versions(
    graph: &mpsc::Sender<MemoryGraphMessage>,
    project_name: &str,
) -> Result<Vec<CompositionVersion>, String> {
    let mut versions = versions_for(graph, project_name).await?;
    versions.sort_by_key(|v| std::cmp::Reverse(v.version));
    Ok(versions)
}

/// Every stored version of one project's design, ascending by version.
async fn versions_for(
    graph: &mpsc::Sender<MemoryGraphMessage>,
    project_name: &str,
) -> Result<Vec<CompositionVersion>, String> {
    let nodes = query_by_props(
        graph,
        VERSION_SUBTYPE,
        &[(P_PROJECT, project_name)],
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
                "[CompositionHistory] a version node for '{project_name}' is unreadable and was skipped"
            ),
        }
    }
    versions.sort_by_key(|v| v.version);
    Ok(versions)
}

/// One stored version node as a [`CompositionVersion`], when it carries its version and its render.
fn version_from_node(node: &AttrNode) -> Option<CompositionVersion> {
    let props = decode_props(&node.properties);
    let get = |key: &str| props.iter().find(|(k, _)| k == key).map(|(_, v)| v);
    let version = get(P_COMPOSITION_VERSION).and_then(|v| v.as_u64())? as u32;
    let rendered = get(P_RENDERED).and_then(|v| v.as_str())?.to_string();
    let fingerprint = get(P_FINGERPRINT)
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let summary = get(P_SUMMARY)
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    Some(CompositionVersion {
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

/// The changed lines between two versions of a project's composition.
///
/// `Err` when the project has no such version — a caller asking to diff two numbers that were never
/// stored is told which one is missing rather than handed an empty diff.
pub async fn diff_composition_versions(
    graph: &mpsc::Sender<MemoryGraphMessage>,
    project_name: &str,
    from: u32,
    to: u32,
) -> Result<VersionDiff, String> {
    let versions = versions_for(graph, project_name).await?;
    let find = |which: u32| -> Result<&CompositionVersion, String> {
        versions
            .iter()
            .find(|v| v.version == which)
            .ok_or_else(|| format!("'{project_name}' has no composition version {which} to diff"))
    };
    let a = find(from)?;
    let b = find(to)?;
    Ok(diff_rendered(from, to, &a.rendered, &b.rendered))
}

// ============================================================================
// Rollback
// ============================================================================

/// Restore `target_version` of a project's composition **as the next version** — a revert, not a reset.
///
/// The target's rendered projection is parsed back into an [`ApplicationSpec`] and stored through
/// [`store_composition_graph`](super::composition_persist::store_composition_graph), which appends the
/// next version. Because nothing is deleted, the version rolled back *from* stays in the chain and a
/// rollback can itself be undone. Rolling back to the version already standing is a no-op (the store's
/// idempotency answers it).
///
/// `composition.spire` is not written here: the file is the person's, and a caller that wants it to
/// follow renders the returned spec.
pub async fn rollback_composition(
    graph: &mpsc::Sender<MemoryGraphMessage>,
    project_name: &str,
    target_version: u32,
) -> Result<ApplicationSpec, String> {
    let versions = versions_for(graph, project_name).await?;
    let target = versions
        .into_iter()
        .find(|v| v.version == target_version)
        .ok_or_else(|| {
            format!("'{project_name}' has no composition version {target_version} to roll back to")
        })?;
    let spec = parse_composition(&target.rendered).map_err(|e| {
        format!("version {target_version} of '{project_name}' cannot be restored: {e}")
    })?;
    let g = decompose(&spec);
    if super::composition_persist::store_composition_graph(graph, project_name, &spec, &g)
        .await
        .is_none()
    {
        return Err(format!(
            "the composition for '{project_name}' could not be stored, so nothing was rolled back"
        ));
    }
    Ok(spec)
}

/// The node `description` for a version: the first non-empty line of the design's description, capped,
/// or a neutral `{project} v{n}` when the design has no prose yet.
fn summary_line(description: &str, project_name: &str, version: u32) -> String {
    let line = description
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    if line.is_empty() {
        return format!("{project_name} v{version}");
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
    use crate::build::application_spec::{examples, parse_spec};
    use crate::subsystems::project::composition_graph::{
        DesignFreshness, DesignRecord, DesignSource,
    };
    use crate::subsystems::project::composition_persist::{
        load_composition_graph, load_design_freshness, store_composition_graph, store_design_record,
    };
    use spire_core::actors::Actor;
    use spire_core::subsystems::graph::memory_graph::MemoryGraphActor;
    use tokio::sync::oneshot;

    const PROJECT: &str = "pm25-meter";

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

    fn pm25() -> ApplicationSpec {
        parse_spec(examples::PM25_METER).expect("the PM2.5 example parses")
    }

    /// The PM2.5 meter with a sentence of its own — a design a person edited, not one a model decided.
    fn described() -> ApplicationSpec {
        let mut spec = pm25();
        spec.description =
            "A room air-quality monitor that samples particulate matter and shows it on screen."
                .to_string();
        spec
    }

    /// Store a design through the one door a composition is stored by, as the scaffold does.
    async fn store(
        graph: &mpsc::Sender<MemoryGraphMessage>,
        project: &str,
        spec: &ApplicationSpec,
    ) {
        let g = decompose(spec);
        assert!(
            store_composition_graph(graph, project, spec, &g)
                .await
                .is_some(),
            "the composition persisted, so its version was recorded"
        );
    }

    /// Distinct designs append versions in order; an identical re-store does **not** grow the chain
    /// (the idempotent store a re-scaffold relies on).
    #[tokio::test]
    async fn a_store_appends_a_version_and_an_identical_re_store_does_not() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let graph = fresh_graph(tmp.path()).await;

        store(&graph, PROJECT, &pm25()).await;
        let first = list_composition_versions(&graph, PROJECT)
            .await
            .expect("list");
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].version, 1);
        assert_eq!(
            first[0].summary, "pm25-meter v1",
            "a design with no prose is named by its project and version"
        );

        // The same design again: the store is idempotent and so is the history.
        store(&graph, PROJECT, &pm25()).await;
        let again = list_composition_versions(&graph, PROJECT)
            .await
            .expect("list");
        assert_eq!(
            again.len(),
            1,
            "an identical re-store must not append a version"
        );

        store(&graph, PROJECT, &described()).await;
        let versions = list_composition_versions(&graph, PROJECT)
            .await
            .expect("list");
        let numbers: Vec<u32> = versions.iter().map(|v| v.version).collect();
        assert_eq!(numbers, vec![2, 1], "newest first");
        assert_eq!(
            versions[0].rendered,
            render_composition(&described()).expect("render"),
            "the newest version's render is the current design's projection"
        );
        assert!(
            versions[0].summary.contains("air-quality monitor"),
            "summary: {}",
            versions[0].summary
        );
        assert_ne!(
            versions[0].fingerprint, versions[1].fingerprint,
            "an edited design fingerprints differently"
        );
    }

    /// Two projects keep two chains — the scope is the project name.
    #[tokio::test]
    async fn one_projects_versions_are_not_anothers() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let graph = fresh_graph(tmp.path()).await;
        store(&graph, "pm25-meter", &pm25()).await;
        store(&graph, "trap", &described()).await;

        let meter = list_composition_versions(&graph, "pm25-meter")
            .await
            .expect("list pm25-meter");
        assert_eq!(meter.len(), 1, "pm25-meter has only its own version");
        assert_eq!(meter[0].summary, "pm25-meter v1", "{meter:#?}");
    }

    /// A diff reports only the line the design changed — the sentence a person added, and nothing else.
    #[tokio::test]
    async fn diffing_two_versions_reports_only_the_changed_lines() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let graph = fresh_graph(tmp.path()).await;
        store(&graph, PROJECT, &pm25()).await;
        store(&graph, PROJECT, &described()).await;

        let diff = diff_composition_versions(&graph, PROJECT, 1, 2)
            .await
            .expect("diff");
        assert_eq!(diff.from, 1);
        assert_eq!(diff.to, 2);
        assert_eq!(
            diff.lines.len(),
            1,
            "one sentence was added and nothing else moved: {diff:#?}"
        );
        assert_eq!(diff.lines[0].kind, DiffKind::Added);
        assert!(
            diff.lines[0].text.contains("air-quality monitor"),
            "the added line is the design's description: {diff:#?}"
        );
        // The unchanged lines (the framework, the board, every unit) are omitted.
        assert!(
            diff.lines
                .iter()
                .all(|l| !l.text.contains("framework:") && !l.text.contains("board:")),
            "only changed lines are reported: {diff:#?}"
        );
    }

    /// A diff naming a version that was never stored is refused, naming the missing version.
    #[tokio::test]
    async fn diffing_an_absent_version_is_refused() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let graph = fresh_graph(tmp.path()).await;
        store(&graph, PROJECT, &pm25()).await;

        let err = diff_composition_versions(&graph, PROJECT, 1, 9)
            .await
            .expect_err("version 9 does not exist");
        assert!(err.contains("no composition version 9"), "{err}");
    }

    /// Rollback restores the old design as the **next** version, keeping the version it came from — a
    /// revert, not a reset — and the graph's decomposition follows it.
    #[tokio::test]
    async fn a_rollback_restores_the_old_design_as_a_new_version_and_keeps_the_history() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let graph = fresh_graph(tmp.path()).await;

        let original = pm25();
        store(&graph, PROJECT, &original).await;
        store(&graph, PROJECT, &described()).await;

        let restored = rollback_composition(&graph, PROJECT, 1)
            .await
            .expect("roll back to v1");
        assert_eq!(
            restored, original,
            "the rolled-back design is the v1 composition"
        );
        assert_eq!(
            load_composition_graph(&graph, PROJECT).await,
            Ok(original.clone()),
            "the graph now holds the restored design"
        );

        let versions = list_composition_versions(&graph, PROJECT)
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

        // And the decision taken on v1 ratifies the restored design again: because the version and the
        // decision fingerprint the same content, a rollback is what makes the record fresh once more.
        let record = DesignRecord::now(&original, DesignSource::CompositionFile, 1);
        store_design_record(&graph, PROJECT, &record)
            .await
            .expect("the record persisted");
        assert_eq!(
            load_design_freshness(&graph, PROJECT)
                .await
                .expect("freshness reads"),
            DesignFreshness::Current,
            "a rollback to the version the decision was taken on reads fresh again"
        );
    }

    /// Rolling back to a version that was never stored is refused by name.
    #[tokio::test]
    async fn rolling_back_to_an_absent_version_is_refused() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let graph = fresh_graph(tmp.path()).await;
        store(&graph, PROJECT, &pm25()).await;

        let err = rollback_composition(&graph, PROJECT, 4)
            .await
            .expect_err("version 4 does not exist");
        assert!(err.contains("no composition version 4"), "{err}");
    }

    /// A version's fingerprint is the one a decision on the same design carries, so the chain and the
    /// design record answer the same question about the same content — which is what lets a rollback to
    /// a decided version read fresh again.
    #[tokio::test]
    async fn a_versions_fingerprint_is_the_one_a_decision_on_it_carries() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let graph = fresh_graph(tmp.path()).await;
        store(&graph, PROJECT, &pm25()).await;

        let record = DesignRecord::now(&pm25(), DesignSource::CompositionFile, 1);
        let versions = list_composition_versions(&graph, PROJECT)
            .await
            .expect("list");
        assert_eq!(
            versions[0].fingerprint, record.decision.fingerprint,
            "the version and the decision fingerprint the same design identically"
        );
        assert_ne!(
            decision::fingerprint(&described()),
            versions[0].fingerprint,
            "an edited design is another fingerprint, which is why the record goes stale"
        );
    }
}
