// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! **Component-spec persistence** — how the memory-graph actor layer stores a component's contract.
//!
//! The decomposed spec ([`super::component_spec::decompose`]) is written the same way an
//! application's composition is ([`super::composition_persist`]), because it is the same kind of
//! thing one level down:
//!
//! - one **anchor** node (`node_type = "idf_component"`, `subtype = "anchor"`, name
//!   `{library}::{component}::component`) carrying the kind, the fill prose, the invariants and a
//!   rendered `SPIRE.component.yaml` copy — the file projection, never the source;
//! - every decomposed node becomes an `AttrNode` (`node_type = "idf_component"`, its `node::`
//!   discriminator as `subtype`, the logical name in `logical`, memory name scoped
//!   `{library}::{component}::{logical}`);
//! - every decomposed edge becomes a `Custom(<predicate>)` relationship between the stored ids.
//!
//! # Why a component is scoped twice
//!
//! A component's *name* is only unique within its library — two libraries may both have an `sps30`
//! that are different code — so the scope is `{library}::{component}`, the same pair the edit history
//! uses. The anchor then sits inside that scope as `component`, which keeps each spec's whole
//! decomposition one prefix away and lets [`load_component_spec`] tell this component's nodes from a
//! sibling's without trusting a property.
//!
//! # A store is a replacement, not an append
//!
//! Re-storing a spec **prunes** the children it no longer states. That matters because a spec can
//! shrink: removing a role or a fact is an edit a person can make, and a loader that read back the
//! old `role.2` beside the new ones would report a contract nobody holds any more.
//!
//! # The record
//!
//! Storing a spec is not the same as **deciding** one — the backfill of a component that predates
//! this graph writes a spec from what the tree already says — so the decision is a node of its own:
//! [`store_component_record`] writes a `design_record` child of the anchor via `HAS_DESIGN_RECORD`
//! carrying the shared [`Decision`](super::decision::Decision), and [`load_component_freshness`]
//! compares its fingerprint with the spec in the graph so a reader is *told* whether the record still
//! stands.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde::Serialize;
use spire_core::models::memory_graph::AttrNode;
use spire_core::subsystems::graph::memory_graph::MemoryGraphMessage;
use tracing::{info, warn};

use super::component_rows;
use super::component_spec::{
    self, edge, node, ComponentRecord, ComponentSource, ComponentSpec, DESIGN_RECORD_NAME, ROOT,
};
use super::decision::DesignFreshness;
use crate::build::idf_projects::{component_kind, ident_of};
use crate::graph_io::{
    create_rel, decode_props, delete_node, encode_props, mem_name, merge_node, query_nodes,
    rels_of_node, un_mem_name, PROP_LOGICAL, QUERY_LIMIT_ALL,
};

/// `node_type` for every decomposed component-spec node (the `node::` subtype carries the kind).
///
/// Distinct from the edit history's `Module`/`idf_component` spine: a history hangs off a node that
/// must survive a spec rewrite, and the store's merge can replace a node, so the two are kept apart
/// deliberately rather than reusing one name for both jobs.
pub const MG_NODE_TYPE: &str = "idf_component";

/// Property carrying the rendered `SPIRE.component.yaml` review copy on the anchor.
pub const PROP_RENDERED: &str = "rendered";
/// Property carrying the stored node's version (store metadata, not part of the spec).
const PROP_VERSION: &str = "version";

/// The file name a component's rendered spec is written to, beside its `CMakeLists.txt`.
pub const COMPONENT_SPEC_FILE: &str = "SPIRE.component.yaml";

fn now() -> chrono::DateTime<chrono::Utc> {
    chrono::Utc::now()
}

/// The graph scope of a component: `{library}::{component}`.
fn component_scope(library: &str, name: &str) -> String {
    mem_name(library, &ident_of(name))
}

/// Persist a component's full decomposition, replacing what the previous store wrote.
///
/// The spec is **validated first** ([`ComponentSpec::validate`]): a role the vocabulary does not know
/// and a device on a library would both reach the prompt as facts, so they are refused before they
/// become anything. Children and edges are best-effort once the anchor is stored — the same rule the
/// composition follows — because a partial graph is recoverable while a refused write is not.
pub async fn store_component_spec(
    mg_tx: &tokio::sync::mpsc::Sender<MemoryGraphMessage>,
    library: &str,
    spec: &ComponentSpec,
) -> Result<String, String> {
    spec.validate()?;
    let scope = component_scope(library, &spec.name);
    let g = component_spec::decompose(spec);

    let anchor_node = g
        .nodes
        .iter()
        .find(|n| n.node_type == node::ANCHOR)
        .ok_or_else(|| "decompose must carry an anchor node".to_string())?;

    let mut anchor_props = encode_props(&anchor_node.properties);
    anchor_props.insert(PROP_VERSION.to_string(), serde_json::json!(1));
    anchor_props.insert(
        PROP_RENDERED.to_string(),
        serde_json::json!(component_spec::render_yaml(spec)),
    );
    let anchor = AttrNode {
        id: uuid::Uuid::new_v4().to_string(),
        node_type: MG_NODE_TYPE.to_string(),
        subtype: Some(node::ANCHOR.to_string()),
        name: mem_name(&scope, ROOT),
        description: anchor_node.description.clone(),
        properties: anchor_props,
        embedding_id: None,
        created_at: now(),
        updated_at: now(),
        version: 1,
    };
    let anchor_id = merge_node(mg_tx, anchor)
        .await
        .map_err(|e| format!("the component anchor for '{scope}' was not stored: {e}"))?
        .id;
    info!("[ComponentPersist] stored component anchor '{scope}' id={anchor_id}");

    let mut id_by_logical: HashMap<String, String> = HashMap::new();
    id_by_logical.insert(ROOT.to_string(), anchor_id.clone());
    for n in g.nodes.iter().filter(|n| n.node_type != node::ANCHOR) {
        let mut properties = encode_props(&n.properties);
        properties.insert(PROP_LOGICAL.to_string(), serde_json::json!(n.name));
        let child = AttrNode {
            id: uuid::Uuid::new_v4().to_string(),
            node_type: MG_NODE_TYPE.to_string(),
            subtype: Some(n.node_type.clone()),
            name: mem_name(&scope, &n.name),
            description: n.description.clone(),
            properties,
            embedding_id: None,
            created_at: now(),
            updated_at: now(),
            version: 1,
        };
        match merge_node(mg_tx, child).await {
            Ok(stored) => {
                id_by_logical.insert(n.name.clone(), stored.id);
            }
            Err(e) => warn!(
                "[ComponentPersist] node '{}' ({}) not stored for '{scope}': {e}",
                n.name, n.node_type
            ),
        }
    }

    for e in &g.edges {
        match (
            id_by_logical.get(&e.from_name),
            id_by_logical.get(&e.to_name),
        ) {
            (Some(from), Some(to)) => {
                if let Err(err) = create_rel(mg_tx, &e.predicate, from, to).await {
                    warn!(
                        "[ComponentPersist] edge '{}' {}->{} not stored for '{scope}': {err}",
                        e.predicate, e.from_name, e.to_name
                    );
                }
            }
            _ => warn!(
                "[ComponentPersist] edge '{}' {}->{} references an unstored node; skipped",
                e.predicate, e.from_name, e.to_name
            ),
        }
    }

    prune_children(mg_tx, &scope, &id_by_logical).await;

    // Append this spec's version to the graph's own history. The anchor keeps only the current
    // projection — and the store's `merge_node` that keeps it is a delete-and-reinsert — so the
    // version chain (`component_history`) is what answers "what did this look like before". Best
    // effort: a lost version note is not a lost spec, and the store has already succeeded.
    if let Err(e) = super::component_history::record_component_version(mg_tx, library, spec).await {
        warn!("[ComponentPersist] version not recorded for '{scope}': {e}");
    }
    Ok(anchor_id)
}

/// Delete this component's stored children that the new decomposition no longer states.
///
/// Best-effort and silent on an unreadable store: the nodes just written are the ones that matter,
/// and a leftover role is a stale answer rather than a lost one. The `design_record` child is left
/// alone — it is the *decision*, not part of the spec, and it is replaced by its own store.
async fn prune_children(
    mg_tx: &tokio::sync::mpsc::Sender<MemoryGraphMessage>,
    scope: &str,
    keep: &HashMap<String, String>,
) {
    let Ok(nodes) = query_nodes(mg_tx, Some(MG_NODE_TYPE), None, None, QUERY_LIMIT_ALL).await
    else {
        return;
    };
    let keep_ids: HashSet<&str> = keep.values().map(String::as_str).collect();
    for n in nodes {
        if n.subtype.as_deref() == Some(node::DESIGN_RECORD) || keep_ids.contains(n.id.as_str()) {
            continue;
        }
        let Some(logical) = un_mem_name(scope, &n.name) else {
            continue;
        };
        if logical == DESIGN_RECORD_NAME {
            continue;
        }
        if let Err(e) = delete_node(mg_tx, &n.id).await {
            warn!("[ComponentPersist] stale node '{logical}' not pruned from '{scope}': {e}");
        }
    }
}

/// **Read a component's stored spec**, when it has one.
///
/// `Ok(None)` means *no spec was ever stored* — the ordinary state of a component that predates this
/// graph — and never "the spec is broken": an anchor that is there but whose decomposition does not
/// rebuild is an `Err`, because a caller that confused the two would backfill over a contract that
/// already exists.
pub async fn load_component_spec(
    mg_tx: &tokio::sync::mpsc::Sender<MemoryGraphMessage>,
    library: &str,
    name: &str,
) -> Result<Option<ComponentSpec>, String> {
    let scope = component_scope(library, name);
    let nodes = query_nodes(mg_tx, Some(MG_NODE_TYPE), None, None, QUERY_LIMIT_ALL).await?;
    let anchor_name = mem_name(&scope, ROOT);
    let Some(anchor) = nodes
        .iter()
        .find(|n| n.subtype.as_deref() == Some(node::ANCHOR) && n.name == anchor_name)
    else {
        return Ok(None);
    };

    let mut g = component_spec::ComponentGraph::default();
    let mut id_to_logical: HashMap<String, String> = HashMap::new();
    g.nodes.push(component_spec::ComponentNode {
        node_type: node::ANCHOR.to_string(),
        name: ROOT.to_string(),
        description: anchor.description.clone(),
        properties: decode_props(&anchor.properties),
    });
    id_to_logical.insert(anchor.id.clone(), ROOT.to_string());

    for n in &nodes {
        if n.id == anchor.id
            || n.subtype.as_deref() == Some(node::ANCHOR)
            || n.subtype.as_deref() == Some(node::DESIGN_RECORD)
        {
            continue;
        }
        let Some(logical) = un_mem_name(&scope, &n.name) else {
            continue; // some other component's decomposition
        };
        let logical = logical.to_string();
        g.nodes.push(component_spec::ComponentNode {
            node_type: n.subtype.clone().unwrap_or_default(),
            name: logical.clone(),
            description: n.description.clone(),
            properties: decode_props(&n.properties),
        });
        id_to_logical.insert(n.id.clone(), logical);
    }

    // Edges: every stored node reports its relationships in both directions, so walking each node
    // covers every edge. Dedupe by (predicate, from, to) — a re-store appends fresh relationships and
    // the logical edge set must not double up.
    let mut seen: HashSet<(String, String, String)> = HashSet::new();
    for id in id_to_logical.keys() {
        for rel in rels_of_node(mg_tx, id).await? {
            let spire_core::models::memory_graph::RelationshipType::Custom(predicate) =
                &rel.edge_type
            else {
                continue;
            };
            let (Some(from), Some(to)) = (
                id_to_logical.get(&rel.from_id),
                id_to_logical.get(&rel.to_id),
            ) else {
                continue; // the design record, or some other component's node
            };
            if !seen.insert((predicate.clone(), from.clone(), to.clone())) {
                continue;
            }
            g.edges.push(component_spec::ComponentEdge {
                predicate: predicate.clone(),
                from_name: from.clone(),
                to_name: to.clone(),
            });
        }
    }

    component_spec::reconstruct(&g).map(Some)
}

/// **Every component record a library states**, in [`components_of`]'s order — the read a caller makes
/// once, before asking the build module for a scaffold.
///
/// The scaffold itself may not read this: it is asked for by flows that hold no graph handle, and the
/// plan phase runs before the tree it would read exists. So the caller that has both resolves it here
/// and hands it to `ScaffoldBuildConfig`, which the build module reads where the catalogue does not
/// describe a component (`component_rows::stated_requirements`).
///
/// A component with **no stored record is absent**, not empty: filling a library's blanks is
/// `idf_add_component` and `idf_component_backfill`'s business, and a record implied here would be a
/// requirement nobody wrote. A store that cannot be read is empty for the same reason a missing
/// directory is: a build must not fail because an optional second speaker had nothing to say. Which
/// components it *silently* lost is [`stated_component_specs_with_unreadable`]'s answer, for the
/// caller that is about to write a build file and can say so.
pub async fn stated_component_specs(
    mg_tx: &tokio::sync::mpsc::Sender<MemoryGraphMessage>,
    root: &Path,
) -> Vec<ComponentSpec> {
    stated_component_specs_with_unreadable(mg_tx, root).await.0
}

/// [`stated_component_specs`], with the components the store **could not answer for**.
///
/// The pair is one answer: a component whose record cannot be read is absent from the specs — the
/// build must not fail because a second speaker had nothing to say — but the caller that is about
/// to write a build file is told *which* ones, so a requirement a person wrote is reported rather
/// than silently missing. [`stated_component_specs`] drops the names, because a reader that only
/// wants the specs should not have to discard a second value.
pub async fn stated_component_specs_with_unreadable(
    mg_tx: &tokio::sync::mpsc::Sender<MemoryGraphMessage>,
    root: &Path,
) -> (Vec<ComponentSpec>, Vec<String>) {
    let library = crate::build::edit_history::library_name(&root.to_string_lossy());
    let mut specs = Vec::new();
    let mut unreadable = Vec::new();
    for name in super::component_status::components_of(root) {
        match load_component_spec(mg_tx, &library, &name).await {
            Ok(Some(spec)) => specs.push(spec),
            Ok(None) => {}
            Err(e) => {
                warn!("[ComponentPersist] '{library}::{name}' not read for the scaffold: {e}");
                unreadable.push(name);
            }
        }
    }
    (specs, unreadable)
}

/// Store the **decision** behind a component spec, linked to its anchor.
///
/// Best-effort once the anchor is found, like the composition's record store: a lost note is not a
/// lost spec. A component with no stored spec has nothing for a record to ratify, which is an `Err`
/// rather than a silent no-op — a caller that recorded nothing would go on reporting the component as
/// decided.
pub async fn store_component_record(
    mg_tx: &tokio::sync::mpsc::Sender<MemoryGraphMessage>,
    library: &str,
    name: &str,
    record: &ComponentRecord,
) -> Result<String, String> {
    let scope = component_scope(library, name);
    let anchor_name = mem_name(&scope, ROOT);
    let anchor = query_nodes(
        mg_tx,
        Some(MG_NODE_TYPE),
        Some(node::ANCHOR),
        Some(&anchor_name),
        1,
    )
    .await?
    .into_iter()
    .next()
    .ok_or_else(|| {
        format!(
            "no component spec is stored for '{scope}', so there is nothing for a record to ratify"
        )
    })?;

    let record_node = component_spec::component_record_node(record);
    let mut properties = encode_props(&record_node.properties);
    properties.insert(
        PROP_LOGICAL.to_string(),
        serde_json::json!(record_node.name),
    );
    let node = AttrNode {
        id: uuid::Uuid::new_v4().to_string(),
        node_type: MG_NODE_TYPE.to_string(),
        subtype: Some(node::DESIGN_RECORD.to_string()),
        name: mem_name(&scope, &record_node.name),
        description: record_node.description.clone(),
        properties,
        embedding_id: None,
        created_at: now(),
        updated_at: now(),
        version: 1,
    };
    let stored = merge_node(mg_tx, node)
        .await
        .map_err(|e| format!("the component record for '{scope}' was not stored: {e}"))?;
    if let Err(e) = create_rel(mg_tx, edge::HAS_DESIGN_RECORD, &anchor.id, &stored.id).await {
        warn!(
            "[ComponentPersist] record {} not linked to the anchor for '{scope}': {e}",
            stored.id
        );
    }
    info!(
        "[ComponentPersist] stored component record for '{scope}': v{} from {} ({})",
        record.decision.version,
        record.decision.source.as_str(),
        record.decision.fingerprint
    );
    Ok(stored.id)
}

/// Read a component's stored record, when it has one.
///
/// `Ok(None)` means **no decision was ever recorded**, never "the record is broken".
pub async fn load_component_record(
    mg_tx: &tokio::sync::mpsc::Sender<MemoryGraphMessage>,
    library: &str,
    name: &str,
) -> Result<Option<ComponentRecord>, String> {
    let scope = component_scope(library, name);
    let nodes = query_nodes(
        mg_tx,
        Some(MG_NODE_TYPE),
        Some(node::DESIGN_RECORD),
        Some(&mem_name(&scope, DESIGN_RECORD_NAME)),
        QUERY_LIMIT_ALL,
    )
    .await?;
    let Some(node) = nodes.into_iter().next() else {
        return Ok(None);
    };
    let g = component_spec::ComponentGraph {
        nodes: vec![component_spec::ComponentNode {
            node_type: node::DESIGN_RECORD.to_string(),
            name: DESIGN_RECORD_NAME.to_string(),
            description: node.description.clone(),
            properties: decode_props(&node.properties),
        }],
        edges: Vec::new(),
    };
    match component_spec::reconstruct_component_record(&g)? {
        Some(record) => Ok(Some(record)),
        None => Err(format!(
            "the stored component record for '{scope}' is present but unreadable"
        )),
    }
}

/// **Does the stored record still ratify the stored spec?** — [`DesignFreshness`], read out of the
/// memory graph.
///
/// `Err` only when the spec is stored and broken; a component with nothing stored is
/// [`DesignFreshness::Absent`], the honest "nobody has decided this yet".
pub async fn load_component_freshness(
    mg_tx: &tokio::sync::mpsc::Sender<MemoryGraphMessage>,
    library: &str,
    name: &str,
) -> Result<DesignFreshness, String> {
    match load_component_spec(mg_tx, library, name).await? {
        None => Ok(DesignFreshness::Absent),
        Some(spec) => {
            let record = load_component_record(mg_tx, library, name).await?;
            Ok(component_spec::freshness(record.as_ref(), &spec))
        }
    }
}

/// **Record `spec` as decided**, keeping the record that still ratifies it.
///
/// The rule the composition's accepting leg follows, applied to a component: an unchanged spec is not
/// decided twice, and an edited one supersedes its record with the next version. A fill that changed
/// nothing *and* arrived through the same door leaves the record alone; one that changed the prose or
/// added a fact is a new decision — which is what makes `freshness` say something after the next store.
///
/// The door counts too. A fill that leaves the spec byte-for-byte identical is still a forward step
/// when the record was `stated`/`stub`, and it must be recorded as `filled` (see
/// [`ComponentSource::supersedes`]). Consulting only the fingerprint left the record reading `stub`
/// after a fill that did not move the prose — the env-sensor component whose fill succeeded yet whose
/// record never said so.
pub async fn decide_component_spec(
    mg_tx: &tokio::sync::mpsc::Sender<MemoryGraphMessage>,
    library: &str,
    spec: &ComponentSpec,
    source: ComponentSource,
) -> Result<ComponentRecord, String> {
    let existing = load_component_record(mg_tx, library, &spec.name).await?;
    if let Some(record) = &existing {
        if record.ratifies(spec) && !source.supersedes(record.decision.source) {
            return Ok(record.clone());
        }
    }
    let version = existing
        .as_ref()
        .map(|record| record.decision.version + 1)
        .unwrap_or(1);
    let record = ComponentRecord::now(spec, source, version);
    store_component_record(mg_tx, library, &spec.name, &record).await?;
    Ok(record)
}

/// The spec a component's **tree** implies, for a component that predates this graph — or one
/// created where no store was open.
///
/// The manifest (`CMakeLists.txt`) says the kind and the directory says the name; nothing else in
/// the tree is consulted. A rendered `SPIRE.component.yaml` beside it is the **projection** of the
/// graph's record ([`write_component_spec_file`]), so it is not read here: a projection is derivative
/// and lossy, and believing it would make the file a second source for a contract the graph owns.
/// The one place a copy is read as data is the import a first store performs
/// ([`imported_component_spec`]), which is explicit about being a one-way door.
///
/// The **requirements** are not invented either: the catalogue row states them
/// ([`component_rows::state_requirements_on`]) because the scaffold reads the row, so a spec that
/// stayed silent about them — or stated them differently — would be a record disagreeing with the
/// build on the day it was written.
///
/// A name with no directory is refused with the path it looked in, and a component whose manifest
/// states no kind is refused by name, because the kind decides the skeleton and is not recoverable.
pub fn implied_component_spec(root: &Path, name: &str) -> Result<ComponentSpec, String> {
    let ident = ident_of(name);
    let dir = root.join("components").join(&ident);
    if !dir.is_dir() {
        return Err(format!(
            "{} has no component '{ident}': there is no components/{ident} directory.",
            root.display()
        ));
    }
    let kind = component_kind(root, &ident).ok_or_else(|| {
        format!(
            "components/{ident} states no kind in its own CMakeLists.txt (no `{}` line), so there is \
             no spec to read from the tree",
            crate::build::idf_projects::COMPONENT_KIND_KEY
        )
    })?;

    let mut spec = ComponentSpec::new(&ident, kind);
    component_rows::state_requirements_on(&mut spec);
    Ok(spec)
}

/// **The one-way import**: the contract a `SPIRE.component.yaml` beside the component states, read
/// once, by the first store that would otherwise mint the record from the tree alone.
///
/// There are flows that write a spec file where no store is open — Foundation's *Add component…* has
/// no project graph to write into, and an installation carried forward from a version that kept the
/// copy as its record — so the copy is the only place their prose, device and roles exist. The first
/// door that stores a record for such a component ([`backfill_component_spec`]) reads it there, and
/// that is the only read: once the graph holds a spec, [`load_component_spec`] answers and the copy is
/// a projection again ([`super::component_provenance::stale_projection`] is the whole of what is
/// asked of it afterwards). Nothing promotes the file back.
///
/// The copy is believed only where it agrees with the manifest: a `SPIRE.component.yaml` whose kind
/// or name describes a different component is not this component's spec, and the import falls back to
/// what the tree implies rather than carrying a lie into the graph. The **requirements** are the
/// catalogue's ([`component_rows::state_requirements_on`]): the copy is the author's record of
/// everything *but* the requirement, so a copy that predates the three fields — or had them stripped
/// by an older write — cannot seed a build the catalogue disagrees with.
///
/// What the store refuses **by fact** is dropped
/// ([`super::component_provenance::drop_unfollowable_facts`]) rather than refusing the whole record: a
/// copy citing another part's document is the `sen66` case, and letting one bad fact stop the import
/// would keep the author's prose, device and roles out of the graph for good. The absence is not
/// hidden — the audit reports a driver with no document of its own, and the repair records the part's
/// page. Everything else the author wrote is taken as it stands.
pub fn imported_component_spec(root: &Path, name: &str) -> Result<ComponentSpec, String> {
    let implied = implied_component_spec(root, name)?;
    let ident = ident_of(name);
    let dir = root.join("components").join(&ident);
    let Ok(text) = std::fs::read_to_string(dir.join(COMPONENT_SPEC_FILE)) else {
        return Ok(implied);
    };
    let Ok(mut spec) = component_spec::parse_yaml(&text) else {
        return Ok(implied);
    };
    if spec.kind != implied.kind || ident_of(&spec.name) != ident {
        return Ok(implied);
    }
    // The directory is the component's identity; a copy that names it differently in case or
    // punctuation is the same component, so the tree's spelling wins.
    spec.name = ident;
    super::component_provenance::drop_unfollowable_facts(&mut spec);
    component_rows::state_requirements_on(&mut spec);
    Ok(spec)
}

/// The spec for a component, **backfilled** when the graph has none.
///
/// This is the first-edit door the older components come through: a library of fourteen components
/// that predate the graph must still be editable, and refusing them until someone hand-writes a spec
/// would make the feature unusable on exactly the projects it is for. The backfill stores what the
/// tree implies, importing a `SPIRE.component.yaml` beside the component once
/// ([`imported_component_spec`]) — after this store the file is only ever a projection — and records
/// it as [`ComponentSource::Stub`]: nobody has filled it, and the record says so rather than
/// pretending a decision was taken.
///
/// Returns `(spec, backfilled)`; `backfilled = false` means the graph already had one.
pub async fn backfill_component_spec(
    mg_tx: &tokio::sync::mpsc::Sender<MemoryGraphMessage>,
    root: &Path,
    library: &str,
    name: &str,
) -> Result<(ComponentSpec, bool), String> {
    if let Some(spec) = load_component_spec(mg_tx, library, name).await? {
        return Ok((spec, false));
    }
    let spec = imported_component_spec(root, name)?;
    store_component_spec(mg_tx, library, &spec).await?;
    let record = ComponentRecord::now(&spec, ComponentSource::Stub, 1);
    if let Err(e) = store_component_record(mg_tx, library, name, &record).await {
        warn!("[ComponentPersist] backfilled spec for '{library}::{name}' with no record: {e}");
    }
    Ok((spec, true))
}

/// **Check the spec's kind against the component's own `CMakeLists.txt`.**
///
/// The manifest is authoritative — it is what every other leg reads, and it is what decided the
/// skeleton — so a spec that says something else describes a *different* component. Refused rather
/// than reconciled: the spec cannot know which of the two a person meant, and picking one would write
/// the wrong skeleton's code. A component whose manifest states no kind (written by hand) is not
/// checked: there is nothing to disagree with.
pub fn check_kind(root: &Path, spec: &ComponentSpec) -> Result<(), String> {
    let Some(stated) = component_kind(root, &spec.name) else {
        return Ok(());
    };
    if stated == spec.kind {
        return Ok(());
    }
    Err(format!(
        "the spec for '{}' says it is a {}, but components/{}/CMakeLists.txt states `{}` — the manifest is authoritative. Correct one of the two and try again; nothing was written.",
        spec.name,
        spec.kind.as_str(),
        ident_of(&spec.name),
        stated.as_str()
    ))
}

/// Write the **rendered copy** of `spec` beside the component's own files.
///
/// A projection, and the only file this module touches: the graph is what every flow reads, and the
/// file exists so a person can open the component's directory and see what it is supposed to be. A
/// write failure is the caller's to weigh — see `idf_add_component` — because losing a copy is not
/// losing the contract.
pub fn write_component_spec_file(
    root: &Path,
    name: &str,
    spec: &ComponentSpec,
) -> Result<PathBuf, String> {
    let ident = ident_of(name);
    let dir = root.join("components").join(&ident);
    if !dir.is_dir() {
        return Err(format!(
            "{} has no component '{ident}': there is no components/{ident} directory.",
            root.display()
        ));
    }
    let path = dir.join(COMPONENT_SPEC_FILE);
    std::fs::write(&path, component_spec::render_yaml(spec))
        .map_err(|e| format!("{} could not be written: {e}", path.display()))?;
    Ok(path)
}

/// How a backfill answered for one row of [`component_rows`](super::component_rows).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BackfillVerdict {
    /// The component is here and nothing described it yet: the row was stored, decided and rendered.
    Written,
    /// The graph holds a spec, but its build requirements disagree with the catalogue — the record
    /// predates them or had them stripped by an older write — so the record was corrected through
    /// [`RepairKind::Requirements`](super::component_provenance::RepairKind::Requirements) and
    /// re-rendered. A store seeded before the requirements feature heals here rather than standing as
    /// a finding nobody can clear.
    Reconciled,
    /// The graph or the copy beside the component already says what it is, so the row was not read.
    Kept,
    /// The row names a component this project does not have — it belongs to another project.
    Absent,
    /// The row disagrees with the component's own manifest, or states something a spec cannot hold.
    Refused,
}

/// One component a backfill considered, and what it did about it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BackfilledComponent {
    pub component: String,
    pub outcome: BackfillVerdict,
    /// Why it was kept or refused, in the words the check itself used.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// **Give the components that predate this graph the spec their own tree implies** — the table's
/// door into the store, one row at a time.
///
/// The same three calls the first edit makes when it backfills a spec (`store_component_spec`,
/// `decide_component_spec` with [`ComponentSource::Stated`], `write_component_spec_file`), so the
/// graph and the rendered copy say the same thing afterwards and the component is editable without
/// the tree being re-read.
///
/// The rules, in the order they matter:
///
/// 1. **A row is only read where neither source says anything yet.** A stored spec (the graph's
///    authority) or a `SPIRE.component.yaml` beside the component (a file the first store imports
///    once, [`imported_component_spec`]) is [`BackfillVerdict::Kept`]: this walks blanks, it does not
///    overwrite anybody's record —
///    that is `idf_component_spec`'s business, and it is asked for by name. The **build
///    requirements** are the one exception: they are the catalogue's to state, not an author's, so a
///    stored spec that disagrees with them is reconciled through the repair's
///    [`Requirements`](super::component_provenance::RepairKind::Requirements) correction and reported
///    [`BackfillVerdict::Reconciled`]. That is what heals a store seeded before the three fields
///    existed without asking anybody to find the repair.
/// 2. **A row for a component the project does not have is skipped, not failed**
///    ([`row_is_here`](super::component_rows::row_is_here)): one table serves every project, and
///    minting a spec for a component whose directory is absent would put a contract in the graph for
///    code that is not there.
/// 3. **The framework is not this library's record.** The table carries the three shipped components
///    (`FRAMEWORK_COMPONENTS`), and they arrive complete with the template, so a row naming one is
///    [`BackfillVerdict::Kept`] with
///    [`framework_record_refusal`](crate::build::idf_projects::framework_record_refusal) as its
///    reason — nothing is wrong, and nothing was written. `Kept` rather than `Refused` because a
///    refusal would read as a problem on every clean library.
/// 4. **The manifest is authoritative** ([`check_kind`]): a row that disagrees with the component's
///    own `CMakeLists.txt` is [`BackfillVerdict::Refused`] with both sides named, and nothing is
///    written.
///
/// `Err` is a store or write failure, not a verdict — every answer about a component is an outcome.
/// A failure ends the walk naming what could not be written; re-running resumes, because a row that
/// was written is [`BackfillVerdict::Kept`] the second time.
pub async fn backfill_from_rows(
    mg_tx: &tokio::sync::mpsc::Sender<MemoryGraphMessage>,
    root: &Path,
) -> Result<Vec<BackfilledComponent>, String> {
    use super::component_rows::{row_is_here, rows, spec_from_row};

    let library = crate::build::edit_history::library_name(&root.to_string_lossy());
    let mut outcomes = Vec::with_capacity(rows().len());
    for row in rows() {
        let ident = row.name.to_string();
        let mut answer = |outcome: BackfillVerdict, reason: Option<String>| {
            outcomes.push(BackfilledComponent {
                component: ident.clone(),
                outcome,
                reason,
            })
        };

        if !row_is_here(root, row) {
            answer(
                BackfillVerdict::Absent,
                Some(format!("this project has no components/{ident}")),
            );
            continue;
        }
        // The framework's components arrive complete with the template: a row naming one has nothing
        // to give it, and a spec beside it would describe this project and nowhere else. Checked
        // before the store is asked, so a backfill can never be the first write to one.
        if crate::build::idf_projects::is_framework_component(&ident) {
            answer(
                BackfillVerdict::Kept,
                Some(crate::build::idf_projects::framework_record_refusal(&ident)),
            );
            continue;
        }
        if let Some(stored) = load_component_spec(mg_tx, &library, &ident).await? {
            // The graph has a spec — but the catalogue's three requirement fields are the build's,
            // not an author's, and a record seeded before they existed (or stripped by an older
            // write) would otherwise stand as a disagreement no door in the pane could clear. Detect
            // it locally, then hand the correction to the one repair — which re-states the
            // requirements, re-decides through the preserved door and re-renders the copy. A spec the
            // catalogue agrees with, or one it does not describe, is untouched.
            let mut wanted = stored.clone();
            component_rows::state_requirements_on(&mut wanted);
            if wanted == stored {
                answer(
                    BackfillVerdict::Kept,
                    Some("the graph already holds a spec for it".to_string()),
                );
                continue;
            }
            match super::component_provenance::repair_component(mg_tx, root, &library, &ident)
                .await
            {
                Ok(outcome) => {
                    use super::component_provenance::RepairVerdict;
                    let verdict = match outcome.outcome {
                        RepairVerdict::Repaired => BackfillVerdict::Reconciled,
                        RepairVerdict::Clean => BackfillVerdict::Kept,
                        RepairVerdict::Refused => BackfillVerdict::Refused,
                    };
                    answer(
                        verdict,
                        outcome.reason.or_else(|| {
                            Some(format!(
                                "the graph's requirements disagreed with the catalogue ({})",
                                ident
                            ))
                        }),
                    );
                }
                // The store would not take the correction: said rather than reported as done, so a
                // reconcile that did not land never reads as a cleared finding.
                Err(e) => answer(
                    BackfillVerdict::Refused,
                    Some(format!(
                        "the graph holds a spec whose requirements the catalogue states differently, and \
                         the correction did not land: {e}"
                    )),
                ),
            }
            continue;
        }
        let copy = root
            .join("components")
            .join(&ident)
            .join(COMPONENT_SPEC_FILE);
        if copy.is_file() {
            answer(
                BackfillVerdict::Kept,
                Some(format!(
                    "components/{ident}/{COMPONENT_SPEC_FILE} is already beside it, and the first \
                     store imports it once rather than a row stating the same thing"
                )),
            );
            continue;
        }

        let spec = spec_from_row(row);
        if let Err(e) = check_kind(root, &spec) {
            answer(BackfillVerdict::Refused, Some(e));
            continue;
        }
        // `store_component_spec` validates too; asking first keeps a refused row out of the store
        // rather than relying on the write to bounce.
        if let Err(e) = spec.validate() {
            answer(BackfillVerdict::Refused, Some(e));
            continue;
        }
        store_component_spec(mg_tx, &library, &spec).await?;
        decide_component_spec(mg_tx, &library, &spec, ComponentSource::Stated).await?;
        write_component_spec_file(root, &ident, &spec)?;
        answer(BackfillVerdict::Written, None);
    }
    Ok(outcomes)
}

/// **What a backfill answers** — the counts the sheet draws and one outcome per row, whichever graph
/// the caller reads.
///
/// Beside [`backfill_from_rows`] rather than in either caller, for the same reason
/// [`super::component_provenance::audit_answer`] is beside its check: the tool router (a model's
/// `idf_component_backfill`) and the coordinator (the sheet's `idf-component/backfill`) hand back one
/// structure, and the graph they read is the caller's choice — a library nobody has opened is backfilled
/// from the library's own store, not from the unopened project's.
pub async fn backfill_answer(
    mg_tx: &tokio::sync::mpsc::Sender<MemoryGraphMessage>,
    args: &serde_json::Value,
) -> serde_json::Value {
    let root = super::component_provenance::requested_root(args);
    match backfill_from_rows(mg_tx, Path::new(&root)).await {
        Ok(outcomes) => {
            let count =
                |verdict: BackfillVerdict| outcomes.iter().filter(|o| o.outcome == verdict).count();
            serde_json::json!({
                "root": root,
                "written": count(BackfillVerdict::Written),
                "reconciled": count(BackfillVerdict::Reconciled),
                "kept": count(BackfillVerdict::Kept),
                "absent": count(BackfillVerdict::Absent),
                "refused": count(BackfillVerdict::Refused),
                "components": outcomes,
            })
        }
        Err(e) => serde_json::json!({ "error": format!("idf_component_backfill: {e}") }),
    }
}

/// **Revise a component's contract** — the body both doors call.
///
/// `idf_component_edit` writes only the code, so an invariant, a role or a device the add stated
/// wrong could never be corrected; this is the door for exactly those. The kind and the name are
/// the tree's and do not move — a new name orphans the directory, and a new kind needs a different
/// skeleton. Everything else a spec states is revisable, replaced field by field and validated
/// exactly as the add validated it.
///
/// It lives here rather than in either caller for the reason [`backfill_answer`] does: the build
/// manager's `tools/call` handler and the coordinator's `tools/call` intercept hand back one structure,
/// and **which graph** the record lives in is the caller's choice — the library's own store for a
/// library nobody has opened as a project, the project graph for the open one. The answer names the
/// root it revised, so a caller can tell which store it wrote.
pub async fn revise_component_spec(
    mg_tx: &tokio::sync::mpsc::Sender<MemoryGraphMessage>,
    args: &serde_json::Value,
) -> serde_json::Value {
    let root = super::component_provenance::requested_root(args);
    let name = args
        .get("name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or_default()
        .to_string();
    if name.is_empty() {
        return serde_json::json!({
            "error": "idf_component_spec: 'name' (the component to revise) is required"
        });
    }
    let library = crate::build::edit_history::library_name(root.as_str());
    // Read the spec the graph holds; a component that predates the graph is backfilled from its own
    // tree first — the same door the first edit uses.
    let (mut spec, _backfilled) =
        match backfill_component_spec(mg_tx, Path::new(&root), &library, &name).await {
            Ok(found) => found,
            Err(e) => return serde_json::json!({ "error": format!("idf_component_spec: {e}") }),
        };
    // The record that already ratifies it names the door the spec arrived through (`stated`,
    // `filled`, `stub`). A revision must not change that door — rewriting the prose of a filled
    // component is not un-filling it — so the same source is re-decided with the next version.
    let source = match load_component_record(mg_tx, &library, &name).await {
        Ok(Some(record)) => record.decision.source,
        _ => ComponentSource::Stated,
    };

    let mut changed = false;
    // Prose and promises are replaced only when the caller states them.
    if let Some(description) = args.get("description").and_then(|v| v.as_str()) {
        spec.description = description.trim().to_string();
        changed = true;
    }
    if let Some(invariants) = args.get("invariants").and_then(|v| v.as_array()) {
        spec.invariants = invariants
            .iter()
            .filter_map(|v| v.as_str())
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_string)
            .collect();
        changed = true;
    }
    if let Some(roles) = args.get("roles").and_then(|v| v.as_array()) {
        spec.provides = roles
            .iter()
            .filter_map(|v| v.as_str())
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_string)
            .collect();
        changed = true;
    }
    // The corpus documents the spec stands on — the provenance a reader checks to tell a protocol
    // written from the datasheet from one written from nothing. Replaced when stated; an empty
    // array clears them. An entry missing its corpus or its document is kept as stated and refused
    // by `validate`, never silently dropped: a fact quietly dropped is provenance quietly lost,
    // which is the very drift this field exists to record.
    if let Some(facts) = args.get("facts").and_then(|v| v.as_array()) {
        spec.facts = facts
            .iter()
            .map(|fact| component_spec::FactRef {
                corpus: fact
                    .get("corpus")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .unwrap_or_default()
                    .to_string(),
                source: fact
                    .get("source")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .unwrap_or_default()
                    .to_string(),
            })
            .collect();
        changed = true;
    }
    // The device, for a driver. A stated empty `part` clears it; a part with a bus sets it (with the
    // address when given). Absent keys leave it alone.
    if args.get("part").is_some() || args.get("bus").is_some() || args.get("address").is_some() {
        let part = args
            .get("part")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or_default()
            .to_string();
        if part.is_empty() {
            spec.device = None;
        } else {
            let bus = args
                .get("bus")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .unwrap_or_default()
                .to_ascii_lowercase();
            let address = args
                .get("address")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_string);
            spec.device = Some(component_spec::ComponentDevice { part, bus, address });
        }
        changed = true;
    }

    if let Err(e) = check_kind(Path::new(&root), &spec) {
        return serde_json::json!({ "error": format!("idf_component_spec: {e}") });
    }
    if let Err(e) = spec.validate() {
        return serde_json::json!({ "error": format!("idf_component_spec: {e}") });
    }

    match store_component_spec(mg_tx, &library, &spec).await {
        Ok(_) => {
            if let Err(e) = decide_component_spec(mg_tx, &library, &spec, source).await {
                warn!(
                    "[ComponentPersist] idf_component_spec {name}: the spec was stored but not recorded: {e}"
                );
            }
            if let Err(e) = write_component_spec_file(Path::new(&root), &name, &spec) {
                warn!(
                    "[ComponentPersist] idf_component_spec {name}: SPIRE.component.yaml was not written: {e}"
                );
            }
            serde_json::json!({
                "component": name,
                "root": root,
                "source": source.as_str(),
                "changed": changed,
                "spec": component_spec::render_yaml(&spec),
            })
        }
        Err(e) => serde_json::json!({ "error": format!("idf_component_spec: {e}") }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build::idf_projects::{component_kind_line, ComponentKind};
    use spire_core::actors::Actor;
    use spire_core::subsystems::graph::memory_graph::MemoryGraphActor;
    use tokio::sync::mpsc;

    /// A real `MemoryGraphActor` over a fresh in-memory store — the actor the app runs, so the round
    /// trip under test is the real one, not a stand-in.
    async fn fresh_graph(dir: &std::path::Path) -> mpsc::Sender<MemoryGraphMessage> {
        let (tx, rx) = mpsc::channel(64);
        let _join = MemoryGraphActor::new().spawn(rx);
        let (reply, ready) = tokio::sync::oneshot::channel();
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
            device: Some(component_spec::ComponentDevice {
                part: "sps30".to_string(),
                bus: "i2c".to_string(),
                address: Some("0x69".to_string()),
            }),
            provides: vec![
                "sensing.particulate".to_string(),
                "sensing.temperature".to_string(),
            ],
            facts: vec![component_spec::FactRef {
                corpus: "device-facts".to_string(),
                source: "sps30.md".to_string(),
            }],
            kconfig: Vec::new(),
            seam: None,
            host_test_requires: Vec::new(),
        }
    }

    #[tokio::test]
    async fn a_spec_roundtrips_through_the_memory_graph() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let graph = fresh_graph(tmp.path()).await;
        store_component_spec(&graph, "spire-idf", &sps30())
            .await
            .expect("stored");
        assert_eq!(
            load_component_spec(&graph, "spire-idf", "sps30").await,
            Ok(Some(sps30()))
        );
    }

    #[tokio::test]
    async fn a_component_with_no_spec_reads_as_none() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let graph = fresh_graph(tmp.path()).await;
        assert_eq!(
            load_component_spec(&graph, "spire-idf", "sps30").await,
            Ok(None)
        );
    }

    #[tokio::test]
    async fn one_components_spec_is_not_anothers() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let graph = fresh_graph(tmp.path()).await;
        store_component_spec(&graph, "spire-idf", &sps30())
            .await
            .expect("stored");
        assert_eq!(
            load_component_spec(&graph, "other-lib", "sps30").await,
            Ok(None),
            "the same component name in another library is another spec"
        );
    }

    #[tokio::test]
    async fn a_re_store_replaces_the_children_the_spec_no_longer_states() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let graph = fresh_graph(tmp.path()).await;
        store_component_spec(&graph, "spire-idf", &sps30())
            .await
            .expect("stored");

        let mut edited = sps30();
        edited.provides = vec!["sensing.particulate".to_string()];
        edited.facts.clear();
        store_component_spec(&graph, "spire-idf", &edited)
            .await
            .expect("re-stored");

        assert_eq!(
            load_component_spec(&graph, "spire-idf", "sps30").await,
            Ok(Some(edited)),
            "a removed role is removed, not left beside the new ones"
        );
    }

    #[tokio::test]
    async fn a_spec_with_an_unknown_role_is_refused_before_anything_is_stored() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let graph = fresh_graph(tmp.path()).await;
        let mut spec = sps30();
        spec.provides = vec!["sensing.particulates".to_string()];
        assert!(store_component_spec(&graph, "spire-idf", &spec)
            .await
            .is_err());
        assert_eq!(
            load_component_spec(&graph, "spire-idf", "sps30").await,
            Ok(None)
        );
    }

    #[tokio::test]
    async fn the_record_decides_the_spec_and_reads_current_until_the_spec_moves() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let graph = fresh_graph(tmp.path()).await;
        store_component_spec(&graph, "spire-idf", &sps30())
            .await
            .expect("stored");
        assert_eq!(
            load_component_freshness(&graph, "spire-idf", "sps30").await,
            Ok(DesignFreshness::Absent)
        );

        let record = ComponentRecord::now(&sps30(), ComponentSource::Stated, 1);
        store_component_record(&graph, "spire-idf", "sps30", &record)
            .await
            .expect("recorded");
        assert_eq!(
            load_component_record(&graph, "spire-idf", "sps30").await,
            Ok(Some(record.clone()))
        );
        assert_eq!(
            load_component_freshness(&graph, "spire-idf", "sps30").await,
            Ok(DesignFreshness::Current)
        );

        let mut edited = sps30();
        edited.description = "Read PM2.5 and PM10.".to_string();
        store_component_spec(&graph, "spire-idf", &edited)
            .await
            .expect("re-stored");
        assert!(matches!(
            load_component_freshness(&graph, "spire-idf", "sps30").await,
            Ok(DesignFreshness::Stale { .. })
        ));
        // …and the re-store did not eat the record, which is the decision, not part of the spec.
        assert_eq!(
            load_component_record(&graph, "spire-idf", "sps30").await,
            Ok(Some(record))
        );
    }

    #[tokio::test]
    async fn deciding_an_unchanged_spec_keeps_the_record_and_an_edited_one_supersedes_it() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let graph = fresh_graph(tmp.path()).await;
        store_component_spec(&graph, "spire-idf", &sps30())
            .await
            .expect("stored");

        let first = decide_component_spec(&graph, "spire-idf", &sps30(), ComponentSource::Stated)
            .await
            .expect("decided");
        assert_eq!(first.decision.version, 1);

        // The same door, the same spec: not decided twice. (A *forward* door is a new decision —
        // that is the separate case `a_fill_persists_even_when_the_prose_is_unchanged` pins down.)
        let again = decide_component_spec(&graph, "spire-idf", &sps30(), ComponentSource::Stated)
            .await
            .expect("decided");
        assert_eq!(
            again, first,
            "an unchanged spec through the same door is not decided twice"
        );

        let mut edited = sps30();
        edited.description = "Read PM2.5 and PM10.".to_string();
        store_component_spec(&graph, "spire-idf", &edited)
            .await
            .expect("re-stored");
        let next = decide_component_spec(&graph, "spire-idf", &edited, ComponentSource::Filled)
            .await
            .expect("decided");
        assert_eq!(next.decision.version, 2);
        assert!(next.ratifies(&edited));
        assert_eq!(
            load_component_freshness(&graph, "spire-idf", "sps30").await,
            Ok(DesignFreshness::Current)
        );
    }

    /// **A fill persists even when the prose is unchanged.** The decision's fingerprint cannot see a
    /// door change, so a `Stated`/`Stub` record whose spec the fill reproduced byte-for-byte was never
    /// superseded: the fill wrote and gated the code, yet the record kept reading "nobody has filled
    /// this" (the env-sensor component whose fill succeeded but whose stored source stayed `stub`).
    /// A forward door is a new decision; a repeat through the same door is not.
    #[tokio::test]
    async fn a_fill_persists_even_when_the_prose_is_unchanged() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let graph = fresh_graph(tmp.path()).await;
        store_component_spec(&graph, "spire-idf", &sps30())
            .await
            .expect("stored");

        let stated = decide_component_spec(&graph, "spire-idf", &sps30(), ComponentSource::Stated)
            .await
            .expect("decided");
        assert_eq!(stated.decision.source, ComponentSource::Stated);
        assert_eq!(stated.decision.version, 1);

        // Same spec, stronger door: the record must catch up to `filled`.
        let filled = decide_component_spec(&graph, "spire-idf", &sps30(), ComponentSource::Filled)
            .await
            .expect("decided");
        assert_eq!(
            filled.decision.source,
            ComponentSource::Filled,
            "the fill was not recorded"
        );
        assert_eq!(
            filled.decision.version,
            stated.decision.version + 1,
            "a forward door is a new decision"
        );
        assert!(filled.ratifies(&sps30()));

        // What is stored says `filled`, not the add's `stated`.
        let stored = load_component_record(&graph, "spire-idf", "sps30")
            .await
            .expect("record reads")
            .expect("there is a record");
        assert_eq!(stored, filled);

        // Provenance moved, content did not: freshness stays `Current`.
        assert_eq!(
            load_component_freshness(&graph, "spire-idf", "sps30").await,
            Ok(DesignFreshness::Current)
        );

        // A second identical fill through the same door is not decided a third time.
        let repeat = decide_component_spec(&graph, "spire-idf", &sps30(), ComponentSource::Filled)
            .await
            .expect("decided");
        assert_eq!(repeat, filled, "a repeat fill is not re-decided");
    }

    #[tokio::test]
    async fn a_record_without_a_spec_is_refused() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let graph = fresh_graph(tmp.path()).await;
        let record = ComponentRecord::now(&sps30(), ComponentSource::Stated, 1);
        assert!(
            store_component_record(&graph, "spire-idf", "sps30", &record)
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn a_component_that_predates_the_graph_is_backfilled_once_as_a_stub() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path();
        let dir = root.join("components").join("sps30");
        std::fs::create_dir_all(dir.join("include")).expect("component dir");
        std::fs::write(
            dir.join("CMakeLists.txt"),
            format!("{}\n", component_kind_line(ComponentKind::Driver)),
        )
        .expect("manifest");
        let graph = fresh_graph(tmp.path()).await;

        let (spec, backfilled) = backfill_component_spec(&graph, root, "spire-idf", "sps30")
            .await
            .expect("backfilled");
        assert!(backfilled);
        assert_eq!(spec, ComponentSpec::new("sps30", ComponentKind::Driver));
        let record = load_component_record(&graph, "spire-idf", "sps30")
            .await
            .expect("record reads")
            .expect("there is a record");
        assert_eq!(record.decision.source, ComponentSource::Stub);
        assert_eq!(record.decision.version, 1);
        assert!(record.ratifies(&spec));

        let (again, backfilled) = backfill_component_spec(&graph, root, "spire-idf", "sps30")
            .await
            .expect("reads back");
        assert!(!backfilled, "the second read is not a second decision");
        assert_eq!(again, spec);
    }

    #[test]
    fn a_spec_that_disagrees_with_the_manifest_is_refused() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dir = tmp.path().join("components").join("sps30");
        std::fs::create_dir_all(&dir).expect("component dir");
        std::fs::write(
            dir.join("CMakeLists.txt"),
            format!(
                "{}
",
                component_kind_line(ComponentKind::Driver)
            ),
        )
        .expect("manifest");

        assert!(check_kind(tmp.path(), &sps30()).is_ok());
        let mut lying = sps30();
        lying.kind = ComponentKind::Library;
        let err = check_kind(tmp.path(), &lying).expect_err("refused");
        assert!(err.contains("says it is a library"), "{err}");
        assert!(err.contains("states `driver`"), "{err}");
    }

    #[test]
    fn a_component_whose_manifest_states_no_kind_is_not_checked() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dir = tmp.path().join("components").join("sps30");
        std::fs::create_dir_all(&dir).expect("component dir");
        std::fs::write(
            dir.join("CMakeLists.txt"),
            "idf_component_register()
",
        )
        .expect("manifest");
        assert!(check_kind(tmp.path(), &sps30()).is_ok());
    }

    #[test]
    fn a_name_with_no_directory_is_refused_with_the_path_it_looked_in() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let err = implied_component_spec(tmp.path(), "sps30").expect_err("refused");
        assert!(err.contains("components/sps30"), "{err}");
        assert!(err.contains("no component"), "{err}");
    }

    #[test]
    fn a_component_without_a_stated_kind_cannot_be_backfilled() {
        let tmp = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(tmp.path().join("components").join("handwritten"))
            .expect("component dir");
        std::fs::write(
            tmp.path().join("components/handwritten/CMakeLists.txt"),
            "idf_component_register()\n",
        )
        .expect("manifest");
        let err = implied_component_spec(tmp.path(), "handwritten").expect_err("refused");
        assert!(err.contains("states no kind"), "{err}");
    }

    /// A manifest for a driver named `sps30`, and nothing else in the tree.
    fn driver_tree() -> tempfile::TempDir {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dir = tmp.path().join("components").join("sps30");
        std::fs::create_dir_all(&dir).expect("component dir");
        std::fs::write(
            dir.join("CMakeLists.txt"),
            format!(
                "idf_component_register()\n{}\n",
                component_kind_line(ComponentKind::Driver)
            ),
        )
        .expect("manifest");
        tmp
    }

    /// **The copy beside a component is not a source**: `implied_component_spec` is the tree's own
    /// answer — the manifest's kind and the catalogue's requirements — and a rendered copy saying
    /// more is a projection of a record this graph does not hold, not a second opinion about it.
    #[test]
    fn the_implied_spec_ignores_the_rendered_copy_beside_the_component() {
        let tmp = driver_tree();
        write_component_spec_file(tmp.path(), "sps30", &sps30()).expect("rendered copy");

        let implied = implied_component_spec(tmp.path(), "sps30").expect("implied");
        assert_eq!(
            implied,
            ComponentSpec::new("sps30", ComponentKind::Driver),
            "the tree states the name and the kind, and the file states nothing this reads"
        );
        assert!(implied.description.is_empty(), "{implied:?}");
        assert!(implied.device.is_none(), "{implied:?}");
    }

    /// **The first store imports the copy once**: the contract Foundation's add — which has no store
    /// to write into — left in the file is taken as it stands, everything but the requirement, which
    /// is the catalogue's.
    #[test]
    fn the_import_reads_the_copy_the_first_store_backfills_from() {
        let tmp = driver_tree();
        write_component_spec_file(tmp.path(), "sps30", &sps30()).expect("rendered copy");

        let imported = imported_component_spec(tmp.path(), "sps30").expect("imported");
        assert_eq!(
            imported,
            sps30(),
            "the file carries the prose, device and roles the create stated"
        );
    }

    #[test]
    fn an_import_refuses_a_copy_that_disagrees_with_the_manifest() {
        let tmp = driver_tree();
        let mut library = sps30();
        library.kind = ComponentKind::Library;
        write_component_spec_file(tmp.path(), "sps30", &library).expect("rendered copy");

        let imported = imported_component_spec(tmp.path(), "sps30").expect("imported");
        assert_eq!(
            imported.kind,
            ComponentKind::Driver,
            "the manifest decides the kind"
        );
        assert!(
            imported.description.is_empty(),
            "a copy describing another component is not imported: {imported:?}"
        );
    }

    /// **The import drops the fact the store refuses rather than the whole record** — the `sen66` case:
    /// a copy citing another part's page imports its prose, device and roles, and the missing document
    /// of its own is the audit's finding to report and the repair's to record.
    #[test]
    fn an_import_drops_a_fact_the_store_refuses_and_keeps_the_rest() {
        let tmp = driver_tree();
        let mut copy = sps30();
        copy.facts = vec![
            component_spec::FactRef {
                corpus: "device-facts".to_string(),
                source: "sht20.md".to_string(),
            },
            component_spec::FactRef {
                corpus: "esp-idf-lib".to_string(),
                source: "sht3x".to_string(),
            },
        ];
        write_component_spec_file(tmp.path(), "sps30", &copy).expect("rendered copy");

        let imported = imported_component_spec(tmp.path(), "sps30").expect("imported");
        assert_eq!(imported.description, sps30().description);
        assert_eq!(imported.device, sps30().device);
        assert_eq!(
            imported.facts.len(),
            1,
            "the neighbour's page is dropped, the context is kept: {:?}",
            imported.facts
        );
        assert_eq!(imported.facts[0].source, "sht3x");
        assert!(
            imported.validate().is_ok(),
            "what was imported is a record the store takes: {:?}",
            imported.validate()
        );
    }

    #[test]
    fn the_rendered_copy_lands_beside_the_component() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dir = tmp.path().join("components").join("sps30");
        std::fs::create_dir_all(&dir).expect("component dir");
        let path = write_component_spec_file(tmp.path(), "sps30", &sps30()).expect("written");
        assert_eq!(path, dir.join(COMPONENT_SPEC_FILE));
        let text = std::fs::read_to_string(&path).expect("read");
        assert!(text.contains("name: sps30"), "{text}");
        assert!(text.contains("part: sps30"), "{text}");
    }
}
