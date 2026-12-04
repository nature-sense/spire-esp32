// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! **Graph-native composition** — the IDF [`ApplicationSpec`] as a decomposed property graph.
//!
//! The graph is Spire's single source of truth, so a project's **composition** lives there as typed
//! nodes and edges (one node per entity) rather than as a JSON/file blob: the anchor (framework and
//! justification), the **board**, the **resources** it composes against, the **facets**
//! (power/storage/network/security), every **unit** (a component, an actor or a ramen stage), every
//! **message** type, and every **message-set** an actor may receive. Files
//! (`composition.spire`, `SPIRE.application.json`) are rendered copies of this graph, never its source.
//!
//! This module is pure: [`decompose`] turns an [`ApplicationSpec`] into a [`CompositionGraph`] of
//! node/edge *specs* (no actor I/O), and [`reconstruct`] rebuilds the [`ApplicationSpec`] from those
//! specs. The memory-graph actor layer ([`super::composition_persist`]) maps the specs to
//! `AttrNode`/`CreateRelationship` messages. Round-tripping is a hard property:
//! `reconstruct(decompose(spec)) == spec`.
//!
//! # The taxonomy
//!
//! * **nodes** — [`node::ANCHOR`] (framework + justification), [`node::BOARD`] (chip/bsp/hal),
//!   [`node::RESOURCE`] (a device the application declares, with the capability it *is*, how it is
//!   reached, and its bus and address), [`node::FACET`] (a
//!   power/storage/network/security lens), [`node::COMPONENT`]/[`node::ACTOR`]/[`node::STAGE`] (a unit,
//!   discriminated by its kind), [`node::MESSAGE`] (a message type, deduplicated by name),
//!   [`node::MESSAGE_SET`] (a named set of kinds an actor may receive), and [`node::DESIGN_RECORD`] (the
//!   decision that produced the composition);
//! * **edges** — containment ([`edge::HAS_BOARD`], [`edge::HAS_RESOURCE`],
//!   [`edge::HAS_FACET`], [`edge::HAS_UNIT`], [`edge::HAS_MESSAGE`], [`edge::HAS_MESSAGE_SET`],
//!   [`edge::HAS_DESIGN_RECORD`]) and
//!   the composition's own wiring ([`edge::USES`], [`edge::SENDS_TO`], [`edge::WIRED_TO`]). The
//!   **resources** hang off the anchor, because a device the application added is no part of the board.
//!
//! # The design record, and staleness
//!
//! A composition can be **stored** without having been **decided**: a person edits `composition.spire`
//! and the graph is re-written from it, which is the supported way to change a design. So the decision
//! is a node of its own rather than a flag on the anchor — [`DesignRecord`], carrying the door the
//! design came through ([`DesignSource`]), when it was decided, its version, and the [`fingerprint`] of
//! the composition it ratifies. [`edge::HAS_DESIGN_RECORD`] hangs it off the anchor.
//!
//! [`freshness`] then answers the one question a reader of the graph has: **does the record still
//! ratify the composition in front of it?** Equal fingerprints are [`DesignFreshness::Current`]; a
//! composition edited since the decision is [`DesignFreshness::Stale`] — the graph's form of the
//! file-side rule that a record must not go on describing a composition a person has since changed
//! (`idf_projects::read_application_and_sync_record`). No record at all is [`DesignFreshness::Absent`],
//! which is honest rather than an error: it is the ordinary state of a project before the design
//! phase, and it is not the same answer as "the design you decided no longer applies".
//!
//! # A note on order and on reference lists
//!
//! The memory store's edges are unordered, so every collection whose *order* is part of the spec
//! (`uses`, `sends_to`, the `wiring` list) is kept as a property on its owner — exactly the way
//! `spec_graph` keeps an actor's `uses` — and the store round-trips it verbatim. The `USES`/`SENDS_TO`/
//! `WIRED_TO` edges are a **derived, traversable projection** of those properties (so "what does
//! `air_quality` use?" is one hop), rebuilt on every store and never read back: the property is
//! authoritative. A `uses` that names a **board part** has no unit to point at, so its edge points at
//! that part's resource node instead — the projection answers for the devices too. Port names
//! (`pulls`/`pushes`) are labels, not entities, so they too are scalars.

use serde_json::{json, Value};

use super::decision::{self, Decision, Source};
pub use super::decision::{fingerprint, DesignFreshness};

use crate::build::application_spec::{
    framework_from_name, ApplicationFramework, ApplicationSpec, BoardChoice, ComponentRole,
    MessageDecl, MessageField, NetworkFacet, PowerFacet, Resource, ResourceVia, SecurityFacet,
    StorageFacet, Unit, UnitKind, UnitSource,
};

/// Node-type discriminators for the decomposed composition graph (stored as the `subtype` of an
/// `idf_composition` AttrNode).
pub mod node {
    pub const ANCHOR: &str = "anchor";
    pub const BOARD: &str = "board";
    /// A device the **application** declares it composes against (see `Resource`).
    pub const RESOURCE: &str = "resource";
    pub const FACET: &str = "facet";
    pub const COMPONENT: &str = "component";
    pub const ACTOR: &str = "actor";
    pub const STAGE: &str = "stage";
    pub const MESSAGE: &str = "message";
    /// A **message-set** (`messages:` in `composition.spire`): the several kinds one actor receives,
    /// derived as a `std::variant`. A top-level block rather than an actor's field, because a set is
    /// shared — two actors may receive one.
    pub const MESSAGE_SET: &str = "message_set";
    /// The decision that produced the composition (one per project; see [`super::DesignRecord`]).
    pub const DESIGN_RECORD: &str = "design_record";
}

/// Edge predicates of the decomposed composition graph.
pub mod edge {
    pub const HAS_BOARD: &str = "HAS_BOARD";
    /// Anchor → a [`node::RESOURCE`] the application declares. Off the **anchor**, not the board: a
    /// resource is the application's claim, and a part the application added is no part of the board.
    pub const HAS_RESOURCE: &str = "HAS_RESOURCE";
    pub const HAS_FACET: &str = "HAS_FACET";
    pub const HAS_UNIT: &str = "HAS_UNIT";
    pub const HAS_MESSAGE: &str = "HAS_MESSAGE";
    /// Anchor → a [`node::MESSAGE_SET`] the application declares. Off the **anchor**, like a resource: a
    /// set is the application's own naming of its inboxes, not any unit's.
    pub const HAS_MESSAGE_SET: &str = "HAS_MESSAGE_SET";
    /// Anchor → the [`node::DESIGN_RECORD`] that ratifies the composition.
    pub const HAS_DESIGN_RECORD: &str = "HAS_DESIGN_RECORD";
    pub const USES: &str = "USES";
    pub const SENDS_TO: &str = "SENDS_TO";
    pub const WIRED_TO: &str = "WIRED_TO";
}

/// Logical name of the anchor node. The store renames it to the project name (see
/// [`super::composition_persist`]); `reconstruct` finds the anchor by its type, so the node's name is
/// only a label here.
pub const ROOT: &str = "composition";

/// Logical name of the single board node.
const BOARD_NAME: &str = "board";

/// The prefix a **resource** node's key carries: the declaration's own name, namespaced.
///
/// A node's `name` is the graph's identity, and a resource deliberately shares its name with the driver
/// component that drives it — one device, one word, because that is what a `uses` speaks. So the key
/// cannot *be* that word, and the name is recovered from the key instead.
const RESOURCE_PREFIX: &str = "resource.";

/// The graph key of the resource node declared as `name`.
fn resource_node(name: &str) -> String {
    format!("{RESOURCE_PREFIX}{name}")
}

/// The prefix a **message-set** node's key carries: the set's own id, namespaced.
///
/// A node's `name` is the graph's identity, and a set's id shares one C++ namespace with the bare message
/// a `message` may name (both are `messages::X`), so a set node's key cannot *be* the id — it is recovered
/// from the key instead, the way a resource's name is.
const MESSAGE_SET_PREFIX: &str = "message_set.";

/// The graph key of the message-set declared as `id`.
fn message_set_node(id: &str) -> String {
    format!("{MESSAGE_SET_PREFIX}{id}")
}

/// Logical name of the single design-record node. The store scopes it `{project}::{this}`, so a
/// project's record is one query away and never collides with another project's.
pub const DESIGN_RECORD_NAME: &str = "design_record";

/// Ordering property carried by ordered collections (`resources`, `units`).
pub const PROP_ORDER: &str = "order";

const P_FRAMEWORK: &str = "framework";
const P_JUSTIFICATION: &str = "justification";
const P_DESCRIPTION: &str = "description";
const P_WIRING: &str = "wiring";
const P_CHIP: &str = "chip";
const P_BSP: &str = "bsp";
const P_HAL: &str = "hal";
/// The **build facts** a design states for its own silicon — `KEY=VALUE` lines the generator writes
/// into `sdkconfig.defaults`. Carried so a graph round trip keeps them: `reconstruct(decompose(spec))`
/// is the identity, and a design's revision floor is a fact a re-scaffold must not drop.
const P_SDKCONFIG: &str = "sdkconfig";
/// The **catalogue id** of the board (`waveshare-esp32-p4-wifi6`) — which physical board, as opposed
/// to which silicon (`chip`) and which support package (`bsp`), neither of which names one board.
const P_BOARD: &str = "board";
const P_BUS: &str = "bus";
const P_ADDRESS: &str = "address";
const P_FACET: &str = "facet";
const P_ROLE: &str = "role";
const P_VIA: &str = "via";
const P_SOURCE: &str = "source";
const P_TYPE: &str = "type";
const P_REGISTRY: &str = "registry";
const P_PROVIDES: &str = "provides";
const P_USES: &str = "uses";
const P_STATE: &str = "state";
const P_SENDS_TO: &str = "sends_to";
const P_PULLS: &str = "pulls";
const P_PUSHES: &str = "pushes";
/// **How often `main/` pumps a ramen chain's source stage**, in milliseconds (`every_ms`) — the one
/// number a pump's loop needs, and a property of the stage rather than of the composition.
const P_EVERY_MS: &str = "every_ms";
const P_SLEEPS: &str = "sleeps";
const P_WAKE: &str = "wake";
const P_STORAGE_ROLE: &str = "storage_role";
const P_NETWORK_ROLE: &str = "network_role";
const P_REQUIRES: &str = "requires";
/// The kinds a [`node::MESSAGE_SET`] is made of (a JSON array of names).
const P_KINDS: &str = "kinds";
/// The **fields** a declared message **type** is made of (a JSON array of `{name, type?, description?}`).
///
/// The one message property that is not a scalar or a list of names: a field is a name, a type carried
/// verbatim and a sentence, so the property is the declaration's own array, written only when the design
/// states one — a set carries none, and its node is the node it always was.
const P_FIELDS: &str = "fields";
// Design-record properties (`node::DESIGN_RECORD`): the provenance of the composition is shared with
// every other spec's record, so its keys live in [`super::decision::prop`] rather than here.
const P_BUDGET: &str = "budget_mah";
const P_TARGET_DAYS: &str = "target_days";
const P_MEDIUM: &str = "medium";
const P_RETENTION: &str = "retention";
const P_TRANSPORT: &str = "transport";
const P_PROVISION: &str = "provision";
/// The **wire contract** a `transport: ble` composition states: the GATT service and the
/// characteristics under it, held as one JSON value. One property rather than a node per
/// characteristic, because the contract is only ever read back whole — it is the composition's
/// statement, not a set anything traverses.
const P_BLE: &str = "ble";

/// A node specification in the decomposed composition graph (logical, pre-actor).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompositionNode {
    /// Discriminator (one of the `node::` constants).
    pub node_type: String,
    /// Logical, graph-unique identity (a unit id, a message name, `board`, `composition`…).
    pub name: String,
    pub description: Option<String>,
    pub properties: Vec<(String, Value)>,
}

impl CompositionNode {
    fn new(node_type: &str, name: &str) -> Self {
        Self {
            node_type: node_type.to_string(),
            name: name.to_string(),
            description: None,
            properties: Vec::new(),
        }
    }

    /// Attach the node's human-readable description (a no-op on an empty string).
    fn described(mut self, description: &str) -> Self {
        if !description.is_empty() {
            self.description = Some(description.to_string());
        }
        self
    }

    fn with(mut self, key: &str, value: Value) -> Self {
        self.properties.push((key.to_string(), value));
        self
    }
}

/// An edge specification (endpoints by logical node `name`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompositionEdge {
    pub predicate: String,
    pub from_name: String,
    pub to_name: String,
}

/// The decomposed composition as pure data (no actor I/O).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CompositionGraph {
    pub nodes: Vec<CompositionNode>,
    pub edges: Vec<CompositionEdge>,
}

pub(crate) fn prop<'a>(n: &'a CompositionNode, key: &str) -> Option<&'a Value> {
    n.properties.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

pub(crate) fn prop_str(n: &CompositionNode, key: &str) -> Option<String> {
    prop(n, key).and_then(|v| v.as_str().map(str::to_string))
}

fn prop_u32(n: &CompositionNode, key: &str) -> Option<u32> {
    prop(n, key).and_then(Value::as_u64).map(|v| v as u32)
}

fn prop_bool(n: &CompositionNode, key: &str) -> bool {
    prop(n, key).and_then(Value::as_bool).unwrap_or(false)
}

/// An ordered list property (a JSON array of strings).
fn prop_list(n: &CompositionNode, key: &str) -> Vec<String> {
    prop(n, key)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// A message declaration's **fields**, in order — a JSON array of `{name, type?, description?}`, read
/// back as the declaration writes it. Absent is the ordinary case (a set, or a declared stub) and is an
/// empty list rather than an error.
fn prop_fields(n: &CompositionNode) -> Vec<MessageField> {
    prop(n, P_FIELDS)
        .and_then(|value| serde_json::from_value(value.clone()).ok())
        .unwrap_or_default()
}

fn order_of(n: &CompositionNode) -> usize {
    prop(n, PROP_ORDER).and_then(Value::as_u64).unwrap_or(0) as usize
}

/// Child nodes of `parent` via `predicate`, ordered by their `order` property.
fn children<'a>(
    g: &'a CompositionGraph,
    parent: &str,
    predicate: &str,
) -> Vec<&'a CompositionNode> {
    let mut out: Vec<&CompositionNode> = g
        .edges
        .iter()
        .filter(|e| e.predicate == predicate && e.from_name == parent)
        .filter_map(|e| g.nodes.iter().find(|n| n.name == e.to_name))
        .collect();
    out.sort_by_key(|n| order_of(n));
    out
}

fn edge(predicate: &str, from: &str, to: &str) -> CompositionEdge {
    CompositionEdge {
        predicate: predicate.to_string(),
        from_name: from.to_string(),
        to_name: to.to_string(),
    }
}

/// The `node::` subtype a [`UnitKind`] decomposes to.
fn kind_str(kind: UnitKind) -> &'static str {
    match kind {
        UnitKind::Component => node::COMPONENT,
        UnitKind::Actor => node::ACTOR,
        UnitKind::Stage => node::STAGE,
    }
}

fn unit_role(s: &str) -> Option<ComponentRole> {
    serde_json::from_value(Value::String(s.to_string())).ok()
}

fn unit_source(s: &str) -> Option<UnitSource> {
    serde_json::from_value(Value::String(s.to_string())).ok()
}

/// The [`ResourceVia`] a `via` property states, or `None` when it states none this knows.
fn resource_via(s: &str) -> Option<ResourceVia> {
    serde_json::from_value(Value::String(s.to_string())).ok()
}

/// `from -> to`, as `wiring` and `validate` write it.
fn parse_wiring(entry: &str) -> Option<(&str, &str)> {
    let (from, to) = entry.split_once("->")?;
    let (from, to) = (from.trim(), to.trim());
    (!from.is_empty() && !to.is_empty()).then_some((from, to))
}

/// Decompose an [`ApplicationSpec`] into its graph-native representation.
/// Deterministic: same spec in → same node/edge set out, in the same order.
pub fn decompose(spec: &ApplicationSpec) -> CompositionGraph {
    let mut g = CompositionGraph::default();

    // Anchor: the framework, its justification and the wiring — the product-wide facts. `description`
    // is the composition's own English (the whole-application prose of `composition.spire`), carried
    // as a property so it survives the graph round trip rather than being a field with no reader.
    let mut anchor = CompositionNode::new(node::ANCHOR, ROOT)
        .described(&spec.justification)
        .with(P_FRAMEWORK, json!(spec.framework.as_str()))
        .with(P_JUSTIFICATION, json!(spec.justification))
        .with(P_WIRING, json!(spec.wiring));
    if !spec.description.is_empty() {
        anchor = anchor.with(P_DESCRIPTION, json!(spec.description));
    }
    g.nodes.push(anchor);

    // Board: which board (its catalogue id), and the chip/bsp/hal derived from it — the silicon and
    // the support package the application is written against.
    let mut board_node = CompositionNode::new(node::BOARD, BOARD_NAME)
        .with(P_BOARD, json!(spec.board.board))
        .with(P_CHIP, json!(spec.board.chip))
        .with(P_BSP, json!(spec.board.bsp))
        .with(P_HAL, json!(spec.board.hal));
    // The build facts, when the design states any: absent rather than empty, so a graph of an
    // ordinary board is unchanged.
    if !spec.board.sdkconfig.is_empty() {
        board_node = board_node.with(P_SDKCONFIG, json!(spec.board.sdkconfig));
    }
    g.nodes.push(board_node);
    g.edges.push(edge(edge::HAS_BOARD, ROOT, BOARD_NAME));

    // Resources: the devices the application declares it composes against, in declaration order.
    for (i, r) in spec.resources.iter().enumerate() {
        let key = resource_node(&r.name);
        let mut n = CompositionNode::new(node::RESOURCE, &key)
            .with(P_ROLE, json!(r.roles))
            .with(PROP_ORDER, json!(i));
        if let Some(v) = r.via {
            n = n.with(P_VIA, json!(v));
        }
        for (key, value) in [(P_BUS, &r.bus), (P_ADDRESS, &r.address)] {
            if !value.is_empty() {
                n = n.with(key, json!(value));
            }
        }
        g.nodes.push(n);
        g.edges.push(edge(edge::HAS_RESOURCE, ROOT, &key));
    }

    push_facets(&mut g, spec);

    // Messages first (deduped, first-seen order) so units can point at them.
    let mut messages: Vec<&str> = Vec::new();
    for u in &spec.units {
        if let Some(m) = &u.message {
            if !messages.contains(&m.as_str()) {
                messages.push(m.as_str());
            }
        }
    }
    for m in &messages {
        g.nodes.push(CompositionNode::new(node::MESSAGE, m));
    }

    // Message declarations: the named inboxes an application states, each a variant of its kinds, and
    // the types it states, each a `struct` of its fields. Off the anchor, like a resource, because a
    // declaration is the application's own naming rather than any unit's — and key-prefixed, because a
    // declaration's id shares one C++ namespace with the bare message a `message` may name, and a node's
    // name is the graph's identity.
    for (i, decl) in spec.messages.iter().enumerate() {
        let key = message_set_node(&decl.id);
        let mut n = CompositionNode::new(node::MESSAGE_SET, &key)
            .with(P_KINDS, json!(decl.kinds))
            .with(PROP_ORDER, json!(i));
        if !decl.fields.is_empty() {
            n = n.with(P_FIELDS, json!(decl.fields));
        }
        if let Some(description) = &decl.description {
            n = n.with(P_DESCRIPTION, json!(description));
        }
        g.nodes.push(n);
        g.edges.push(edge(edge::HAS_MESSAGE_SET, ROOT, &key));
    }

    // What a `uses` can reach: a unit, or a declared resource with no unit of its own (a part of the
    // board). The `USES` edges exist as a one-hop projection, so they point at whichever node actually
    // exists — the store skips an edge to a node nobody wrote, and a skipped edge is a traversal that
    // silently answers nothing.
    let unit_names: Vec<&str> = spec.units.iter().map(|u| u.id.as_str()).collect();
    let resource_names: Vec<&str> = spec.resources.iter().map(|r| r.name.as_str()).collect();

    for (i, u) in spec.units.iter().enumerate() {
        let mut n = CompositionNode::new(kind_str(u.kind), &u.id)
            .with(PROP_ORDER, json!(i))
            .with(P_USES, json!(u.uses))
            .with(P_SENDS_TO, json!(u.sends_to))
            .with(P_SLEEPS, json!(u.sleeps));
        if let Some(v) = &u.role {
            n = n.with(P_ROLE, json!(v));
        }
        if let Some(v) = &u.source {
            n = n.with(P_SOURCE, json!(v));
        }
        for (key, value) in [
            (P_DESCRIPTION, &u.description),
            (P_REGISTRY, &u.registry),
            (P_TYPE, &u.type_name),
            (P_PROVIDES, &u.provides),
            (P_BUS, &u.bus),
            (P_STATE, &u.state),
            (P_PULLS, &u.pulls),
            (P_PUSHES, &u.pushes),
            (P_WAKE, &u.wake),
            (P_STORAGE_ROLE, &u.storage_role),
            (P_NETWORK_ROLE, &u.network_role),
        ] {
            if let Some(v) = value {
                n = n.with(key, json!(v));
            }
        }
        // The pump's period is a **number**, so it is written beside the scalars above rather than in the
        // list of optional strings — a design that states none keeps the node it always had.
        if let Some(v) = u.every_ms {
            n = n.with(P_EVERY_MS, json!(v));
        }
        g.nodes.push(n);

        g.edges.push(edge(edge::HAS_UNIT, ROOT, &u.id));
        for target in &u.uses {
            // A unit is reached by its own id; a board part has no unit, so the edge reaches its resource
            // node. A name that is both (a driver's resource shares the component's id) is the unit.
            let to = if !unit_names.contains(&target.as_str())
                && resource_names.contains(&target.as_str())
            {
                resource_node(target)
            } else {
                target.clone()
            };
            g.edges.push(edge(edge::USES, &u.id, &to));
        }
        for target in &u.sends_to {
            g.edges.push(edge(edge::SENDS_TO, &u.id, target));
        }
        if let Some(m) = &u.message {
            g.edges.push(edge(edge::HAS_MESSAGE, &u.id, m));
        }
    }

    // Derived wiring edges: the traversable form of the `wiring` property above.
    for w in &spec.wiring {
        if let Some((from, to)) = parse_wiring(w) {
            g.edges.push(edge(edge::WIRED_TO, from, to));
        }
    }

    g
}

/// One `facet` node per facet the composition states (a facet nobody states is absent, not empty).
fn push_facets(g: &mut CompositionGraph, spec: &ApplicationSpec) {
    if let Some(p) = &spec.power {
        let mut n = CompositionNode::new(node::FACET, "power").with(P_FACET, json!("power"));
        if let Some(v) = p.budget_mah {
            n = n.with(P_BUDGET, json!(v));
        }
        if let Some(v) = p.target_days {
            n = n.with(P_TARGET_DAYS, json!(v));
        }
        g.nodes.push(n);
        g.edges.push(edge(edge::HAS_FACET, ROOT, "power"));
    }
    if let Some(s) = &spec.storage {
        let mut n = CompositionNode::new(node::FACET, "storage").with(P_FACET, json!("storage"));
        if let Some(v) = &s.medium {
            n = n.with(P_MEDIUM, json!(v));
        }
        if let Some(v) = &s.retention {
            n = n.with(P_RETENTION, json!(v));
        }
        g.nodes.push(n);
        g.edges.push(edge(edge::HAS_FACET, ROOT, "storage"));
    }
    if let Some(net) = &spec.network {
        let mut n = CompositionNode::new(node::FACET, "network").with(P_FACET, json!("network"));
        if let Some(v) = &net.transport {
            n = n.with(P_TRANSPORT, json!(v));
        }
        if let Some(v) = &net.provision {
            n = n.with(P_PROVISION, json!(v));
        }
        if let Some(v) = &net.ble {
            n = n.with(P_BLE, json!(v));
        }
        g.nodes.push(n);
        g.edges.push(edge(edge::HAS_FACET, ROOT, "network"));
    }
    if let Some(sec) = &spec.security {
        g.nodes.push(
            CompositionNode::new(node::FACET, "security")
                .with(P_FACET, json!("security"))
                .with(P_REQUIRES, json!(sec.requires)),
        );
        g.edges.push(edge(edge::HAS_FACET, ROOT, "security"));
    }
}

/// Rebuild an [`ApplicationSpec`] from a decomposed [`CompositionGraph`].
pub fn reconstruct(g: &CompositionGraph) -> Result<ApplicationSpec, String> {
    let anchor = g
        .nodes
        .iter()
        .find(|n| n.node_type == node::ANCHOR)
        .ok_or("no composition anchor node")?;

    let framework = prop_str(anchor, P_FRAMEWORK)
        .ok_or("the composition anchor is missing its 'framework' property")?;
    let framework = framework_from_name(&framework)?;
    let justification = prop_str(anchor, P_JUSTIFICATION).unwrap_or_default();
    let description = prop_str(anchor, P_DESCRIPTION).unwrap_or_default();
    let wiring = prop_list(anchor, P_WIRING);

    let board_node = g.nodes.iter().find(|n| n.node_type == node::BOARD);
    let board = match board_node {
        Some(b) => BoardChoice {
            board: prop_str(b, P_BOARD).unwrap_or_default(),
            chip: prop_str(b, P_CHIP).unwrap_or_default(),
            bsp: prop_str(b, P_BSP).unwrap_or_default(),
            hal: prop_str(b, P_HAL).unwrap_or_default(),
            sdkconfig: prop_list(b, P_SDKCONFIG),
        },
        None => BoardChoice::default(),
    };

    let resources = children(g, &anchor.name, edge::HAS_RESOURCE)
        .into_iter()
        .map(|n| Resource {
            // The key is namespaced because a resource shares its name with the driver that drives it;
            // the declaration's own name is the rest of it.
            name: n
                .name
                .strip_prefix(RESOURCE_PREFIX)
                .unwrap_or(n.name.as_str())
                .to_string(),
            roles: prop_list(n, P_ROLE),
            via: prop_str(n, P_VIA).as_deref().and_then(resource_via),
            bus: prop_str(n, P_BUS).unwrap_or_default(),
            address: prop_str(n, P_ADDRESS).unwrap_or_default(),
        })
        .collect();

    let (mut power, mut storage, mut network, mut security) = (None, None, None, None);
    for f in children(g, &anchor.name, edge::HAS_FACET) {
        match prop_str(f, P_FACET).as_deref() {
            Some("power") => {
                power = Some(PowerFacet {
                    budget_mah: prop_u32(f, P_BUDGET),
                    target_days: prop_u32(f, P_TARGET_DAYS),
                })
            }
            Some("storage") => {
                storage = Some(StorageFacet {
                    medium: prop_str(f, P_MEDIUM),
                    retention: prop_str(f, P_RETENTION),
                })
            }
            Some("network") => {
                network = Some(NetworkFacet {
                    transport: prop_str(f, P_TRANSPORT),
                    provision: prop_str(f, P_PROVISION),
                    // The wire contract is read back whole, as it was written: a `ble` block that did
                    // not survive the graph would re-render `composition.spire` without the very
                    // contract the gate insists on.
                    ble: prop(f, P_BLE).and_then(|v| serde_json::from_value(v.clone()).ok()),
                })
            }
            Some("security") => {
                security = Some(SecurityFacet {
                    requires: prop_list(f, P_REQUIRES),
                })
            }
            _ => {}
        }
    }

    let mut units = Vec::new();
    for n in children(g, &anchor.name, edge::HAS_UNIT) {
        let kind = match n.node_type.as_str() {
            node::COMPONENT => UnitKind::Component,
            node::ACTOR => UnitKind::Actor,
            node::STAGE => UnitKind::Stage,
            other => {
                return Err(format!(
                    "'{other}' is not a unit kind in a composition graph"
                ))
            }
        };
        let message = g
            .edges
            .iter()
            .find(|e| e.predicate == edge::HAS_MESSAGE && e.from_name == n.name)
            .map(|e| e.to_name.clone());
        units.push(Unit {
            id: n.name.clone(),
            kind,
            description: prop_str(n, P_DESCRIPTION),
            role: prop_str(n, P_ROLE).as_deref().and_then(unit_role),
            source: prop_str(n, P_SOURCE).as_deref().and_then(unit_source),
            registry: prop_str(n, P_REGISTRY),
            type_name: prop_str(n, P_TYPE),
            provides: prop_str(n, P_PROVIDES),
            bus: prop_str(n, P_BUS),
            uses: prop_list(n, P_USES),
            message,
            state: prop_str(n, P_STATE),
            sends_to: prop_list(n, P_SENDS_TO),
            pulls: prop_str(n, P_PULLS),
            pushes: prop_str(n, P_PUSHES),
            every_ms: prop_u32(n, P_EVERY_MS),
            sleeps: prop_bool(n, P_SLEEPS),
            wake: prop_str(n, P_WAKE),
            storage_role: prop_str(n, P_STORAGE_ROLE),
            network_role: prop_str(n, P_NETWORK_ROLE),
        });
    }

    let messages = children(g, &anchor.name, edge::HAS_MESSAGE_SET)
        .into_iter()
        .map(|n| MessageDecl {
            // The key is namespaced because a declaration's id shares the `messages::` namespace with
            // the bare message a `message` may name; the declaration's own id is the rest of it.
            id: n
                .name
                .strip_prefix(MESSAGE_SET_PREFIX)
                .unwrap_or(n.name.as_str())
                .to_string(),
            kinds: prop_list(n, P_KINDS),
            fields: prop_fields(n),
            description: prop_str(n, P_DESCRIPTION),
        })
        .collect();

    Ok(ApplicationSpec {
        description,
        framework,
        justification,
        board,
        resources,
        messages,
        units,
        wiring,
        power,
        storage,
        network,
        security,
    })
}

/// **How a design came to be** — the door the composition arrived through.
///
/// Recorded rather than inferred, because the doors are not interchangeable to a reader: a
/// decomposition a person *wrote* in `composition.spire` carries different confidence than one a
/// *model* proposed from a description, and a record that did not say which is a record that cannot say
/// "a person reviewed this" and mean anything by it.
///
/// The axis is **who decided**. Only [`Self::CompositionFile`] is a door a request can come through
/// now: a `composition.spire` is the one way a design is stated, so it is the one name a current
/// caller hands back. [`Self::Answers`] and [`Self::Model`] survive because they were **recorded** —
/// a graph written while the design form existed still says which of the two its owner went through,
/// and a reader of that graph has to be able to read what it says. They are read, never written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesignSource {
    /// The **caller's answers** decided: a `createProject/DesignApplication` with the framework pinned,
    /// so the decomposition was filled in around a choice that was already made. Read from a graph
    /// written while that door existed; never written now.
    Answers,
    /// A `composition.spire` a person handed in (`createProject/ParseComposition`) — or the one a tree
    /// already carried, which is the same file by a different road.
    CompositionFile,
    /// The **model** decided: a `createProject/DesignApplication` with no framework pinned, where the
    /// choice was the model's to make and justify and a person accepted it at review. Read from a graph
    /// written while that door existed; never written now.
    Model,
}

impl DesignSource {
    pub fn as_str(self) -> &'static str {
        match self {
            DesignSource::Answers => "answers",
            DesignSource::CompositionFile => "composition_file",
            DesignSource::Model => "model",
        }
    }

    pub fn from_name(name: &str) -> Result<Self, String> {
        match name {
            "answers" => Ok(DesignSource::Answers),
            "composition_file" => Ok(DesignSource::CompositionFile),
            "model" => Ok(DesignSource::Model),
            other => Err(format!(
                "'{other}' is not a design source (expected `answers`, `composition_file` or `model`)"
            )),
        }
    }

    /// **The door an accepted design came through**, from what the caller said and what the tree did —
    /// the rule the leg that writes a tree records a decision by.
    ///
    /// The two inputs are the only things a scaffold knows, and they are not the same kind of thing. A
    /// caller that **states** a door is believed: the door is not recoverable from the spec (nothing in
    /// a composition says who chose it), so what the caller says is the only record of it — and a caller
    /// reading *this* project's `composition.spire` is exactly the `CompositionFile` case, which is why
    /// a stated door wins even over a tree that decided.
    ///
    /// A caller that says nothing leaves one fact behind: a tree that already carried a design **was**
    /// the design — the leg resolved the two and dropped the caller's copy, so the composition written
    /// is the file's. That is read off the tree rather than guessed, and recorded as
    /// [`DesignSource::CompositionFile`].
    ///
    /// `None` — neither stated nor readable — records **nothing**: the composition is stored and no
    /// decision is attached to it, so [`freshness`] answers [`DesignFreshness::Absent`]. Guessing here
    /// would mean asserting a decision a request declined to make, which is exactly what the record
    /// exists not to do.
    pub fn accepted(
        stated: Option<DesignSource>,
        caller_design_dropped: bool,
    ) -> Option<DesignSource> {
        match (stated, caller_design_dropped) {
            (Some(stated), _) => Some(stated),
            (None, true) => Some(DesignSource::CompositionFile),
            (None, false) => None,
        }
    }
}

/// The application's doors in the shared vocabulary: a [`Decision`] can project and parse itself
/// without knowing which spec it belongs to (see [`super::decision::Source`]).
impl Source for DesignSource {
    fn as_str(self) -> &'static str {
        DesignSource::as_str(self)
    }

    fn from_name(name: &str) -> Result<Self, String> {
        DesignSource::from_name(name)
    }
}

/// The **design record**: the decision that produced a composition, and the fingerprint of the
/// composition it ratifies.
///
/// Stored as a [`node::DESIGN_RECORD`] child of the anchor ([`edge::HAS_DESIGN_RECORD`]). The
/// versioned core — door, version, timestamp, fingerprint — is the shared [`Decision`], so a component
/// spec's record is the same shape and reads the same way. The framework and justification are
/// mirrored here from the anchor deliberately: a decision should read as one self-contained statement,
/// and a reader asking "why is this an actors application?" should not have to join two nodes to find
/// out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignRecord {
    /// The shared versioned core: the door, when, the version and what it ratifies.
    pub decision: Decision<DesignSource>,
    /// The framework the composition is built on (mirrored for one-stop reading; the anchor is the
    /// composition's own statement of it).
    pub framework: ApplicationFramework,
    /// Why this composition — the anchor's justification, mirrored for the same reason.
    pub justification: String,
}

impl DesignRecord {
    /// The record for `spec`, decided now, through `source`, as design `version`.
    pub fn now(spec: &ApplicationSpec, source: DesignSource, version: u32) -> Self {
        Self::at(spec, source, version, chrono::Utc::now())
    }

    /// [`Self::now`] with the clock passed in, so a caller that already stamped the decision — the leg
    /// that accepted it does — records *that* instant rather than a second one microseconds later.
    pub fn at(
        spec: &ApplicationSpec,
        source: DesignSource,
        version: u32,
        decided_at: chrono::DateTime<chrono::Utc>,
    ) -> Self {
        Self {
            decision: Decision::at(spec, source, version, decided_at),
            framework: spec.framework,
            justification: spec.justification.clone(),
        }
    }

    /// Whether this record still ratifies `spec` — [`freshness`], for the single-record case.
    pub fn ratifies(&self, spec: &ApplicationSpec) -> bool {
        self.decision.ratifies(spec)
    }
}

/// Does `record` still ratify `spec`? The pure derivation behind
/// [`load_design_freshness`](super::composition_persist::load_design_freshness).
pub fn freshness(record: Option<&DesignRecord>, spec: &ApplicationSpec) -> DesignFreshness {
    match record {
        None => DesignFreshness::Absent,
        Some(record) => decision::freshness(Some(&record.decision), &fingerprint(spec)),
    }
}

/// The `design_record` node for `record` — a projection of the *decision*, not of the composition.
pub fn design_record_node(record: &DesignRecord) -> CompositionNode {
    let mut node = CompositionNode::new(node::DESIGN_RECORD, DESIGN_RECORD_NAME)
        .described(&record.justification)
        .with(P_FRAMEWORK, json!(record.framework.as_str()))
        .with(P_JUSTIFICATION, json!(record.justification));
    node.properties.extend(record.decision.props());
    node
}

/// Attach `record` to a decomposed composition: the record node, plus the anchor's
/// [`edge::HAS_DESIGN_RECORD`].
///
/// Deliberately **not** part of [`decompose`], because decomposing a composition is not deciding one:
/// the graph a store writes is the composition, and a record is added when a design is *accepted*.
/// [`reconstruct`] ignores the node, so attaching a record never changes the composition read back.
pub fn attach_design_record(g: &mut CompositionGraph, record: &DesignRecord) {
    g.nodes.push(design_record_node(record));
    g.edges
        .push(edge(edge::HAS_DESIGN_RECORD, ROOT, DESIGN_RECORD_NAME));
}

/// Read the [`DesignRecord`] back out of a decomposed composition, when it carries one.
///
/// `Ok(None)` means *no record*, and never *a broken record*: a node that is there but missing its
/// framework, source, timestamp or fingerprint is refused, because reading a corrupt decision as no
/// decision is the confident kind of wrong — a caller would report the project as merely undecided and
/// let it be re-designed over a decision nobody ever superseded.
pub fn reconstruct_design_record(g: &CompositionGraph) -> Result<Option<DesignRecord>, String> {
    let Some(n) = g.nodes.iter().find(|n| n.node_type == node::DESIGN_RECORD) else {
        return Ok(None);
    };
    let framework = prop_str(n, P_FRAMEWORK)
        .ok_or_else(|| "the design record is missing its 'framework' property".to_string())?;
    let decision = Decision::from_props(&n.properties)?;
    Ok(Some(DesignRecord {
        decision,
        framework: framework_from_name(&framework)?,
        justification: prop_str(n, P_JUSTIFICATION).unwrap_or_default(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build::application_spec::{examples, parse_spec};

    fn pm25() -> ApplicationSpec {
        parse_spec(examples::PM25_METER).expect("the PM2.5 example parses")
    }

    fn count(g: &CompositionGraph, subtype: &str) -> usize {
        g.nodes.iter().filter(|n| n.node_type == subtype).count()
    }

    fn edge_count(g: &CompositionGraph, predicate: &str) -> usize {
        g.edges.iter().filter(|e| e.predicate == predicate).count()
    }

    #[test]
    fn pm25_decomposes_into_the_expected_shape() {
        let g = decompose(&pm25());
        assert_eq!(
            g.nodes.len(),
            16,
            "anchor + board + 2 resources + 8 units + 4 messages"
        );
        assert_eq!(
            g.edges.len(),
            29,
            "16 containment + 3 USES + 5 SENDS_TO + 5 WIRED_TO"
        );
        assert_eq!(count(&g, node::ANCHOR), 1);
        assert_eq!(count(&g, node::BOARD), 1);
        assert_eq!(count(&g, node::RESOURCE), 2);
        assert_eq!(count(&g, node::COMPONENT), 3);
        assert_eq!(count(&g, node::ACTOR), 5);
        assert_eq!(count(&g, node::MESSAGE), 4, "Tick/Reading/Report/Gesture");
        assert_eq!(edge_count(&g, edge::HAS_BOARD), 1);
        assert_eq!(edge_count(&g, edge::HAS_UNIT), 8);
        assert_eq!(edge_count(&g, edge::HAS_MESSAGE), 5);
        // Resources hang off the anchor, not the board: a device the application adds is its own.
        assert_eq!(edge_count(&g, edge::HAS_RESOURCE), 2);
        assert!(g
            .edges
            .iter()
            .any(|e| e.predicate == edge::HAS_RESOURCE && e.from_name == ROOT));
        // The composition's own wiring is a traversable relationship.
        assert!(g.edges.iter().any(|e| e.predicate == edge::USES
            && e.from_name == "sampler"
            && e.to_name == "sps30"));
        assert!(g.edges.iter().any(|e| e.predicate == edge::SENDS_TO
            && e.from_name == "touch"
            && e.to_name == "sampler"));
        assert!(g.edges.iter().any(|e| e.predicate == edge::WIRED_TO
            && e.from_name == "sampler"
            && e.to_name == "air_quality"));
    }

    /// A design whose actor receives a **message-set**, for the graph tests.
    const SUPERVISED_TRIAGE: &str = r#"{
      "framework": "actors",
      "justification": "a supervisor that reacts to a reading, a command and a heartbeat",
      "board": { "chip": "esp32s3", "bsp": "m5stack_core_s3" },
      "messages": [
        { "id": "supervision", "kinds": ["Reading", "Command", "Heartbeat"],
          "description": "everything the supervisor reacts to" }
      ],
      "units": [
        { "id": "sensor", "kind": "component", "role": "driver", "source": "stub", "bus": "i2c",
          "provides": "a reading" },
        { "id": "supervisor", "kind": "actor", "message": "supervision", "uses": ["sensor"],
          "state": "the last reading" },
        { "id": "view", "kind": "actor", "message": "Command", "sends_to": ["supervisor"] }
      ],
      "wiring": [ "supervisor -> view" ]
    }"#;

    /// A message-set is a node of its own — an inbox that takes several kinds — and it survives the graph.
    ///
    /// Its key is namespaced (`message_set.supervision`) rather than the bare id, because a set's id shares
    /// one C++ namespace with the bare message a `message` may name. A node's `name` is the graph's
    /// identity, so the two cannot be one word.
    #[test]
    fn a_message_set_is_a_node_of_its_own_and_roundtrips() {
        let spec = parse_spec(SUPERVISED_TRIAGE).expect("the message-set design parses");

        let g = decompose(&spec);
        assert_eq!(count(&g, node::MESSAGE_SET), 1);
        assert_eq!(edge_count(&g, edge::HAS_MESSAGE_SET), 1);
        // Off the anchor, like a resource: a set is the application's own naming, not any unit's.
        assert!(g.edges.iter().any(|e| {
            e.predicate == edge::HAS_MESSAGE_SET
                && e.from_name == ROOT
                && e.to_name == "message_set.supervision"
        }));

        let set_node = g
            .nodes
            .iter()
            .find(|n| n.node_type == node::MESSAGE_SET)
            .expect("the set node");
        assert_eq!(set_node.name, "message_set.supervision");
        assert_eq!(
            set_node
                .properties
                .iter()
                .find(|(key, _)| key == P_KINDS)
                .map(|(_, value)| value.as_array().expect("kinds is an array").len()),
            Some(3)
        );

        assert_eq!(reconstruct(&g).expect("reconstruct"), spec);
    }

    /// A design whose actor receives a **declared message type** — the shape stated, not left to the fill.
    const DECLARED_READING: &str = r#"{
      "framework": "actors",
      "justification": "a reading whose shape the design states rather than leaving to the fill",
      "board": { "chip": "esp32s3", "bsp": "m5stack_core_s3" },
      "messages": [
        { "id": "Reading",
          "description": "One SPS30 sample, as the driver reported it.",
          "fields": [
            { "name": "pm_2_5", "type": "uint16", "description": "PM2.5 as a raw count" },
            { "name": "temperature", "type": "float" }
          ] }
      ],
      "units": [
        { "id": "sensor", "kind": "component", "role": "driver", "source": "stub", "bus": "i2c",
          "provides": "a reading" },
        { "id": "air_quality", "kind": "actor", "message": "Reading", "uses": ["sensor"],
          "state": "the last reading" },
        { "id": "view", "kind": "actor", "message": "Reading" }
      ],
      "wiring": [ "air_quality -> view" ]
    }"#;

    /// A **declared message type** travels as a node of its own with its fields, and comes back whole.
    ///
    /// The fields are the part of a declaration the graph could quietly lose: everything else about a
    /// declaration is a scalar or a list of names, and a round trip that dropped the members would give a
    /// project whose own record disagrees with the stub it generated.
    #[test]
    fn a_declared_message_travels_with_its_fields() {
        let spec = parse_spec(DECLARED_READING).expect("the declared-message design parses");

        let g = decompose(&spec);
        assert_eq!(count(&g, node::MESSAGE_SET), 1);
        assert!(g.edges.iter().any(|e| {
            e.predicate == edge::HAS_MESSAGE_SET
                && e.from_name == ROOT
                && e.to_name == "message_set.Reading"
        }));

        let node = g
            .nodes
            .iter()
            .find(|n| n.node_type == node::MESSAGE_SET)
            .expect("the declaration's node");
        let fields = prop(node, P_FIELDS)
            .and_then(|value| value.as_array())
            .expect("the fields are written as an array");
        assert_eq!(fields.len(), 2);
        assert_eq!(fields[0]["name"], "pm_2_5");
        assert_eq!(fields[0]["type"], "uint16");
        assert_eq!(fields[0]["description"], "PM2.5 as a raw count");
        // A type carries no kinds, and a set carries no fields: the two shapes never share a node.
        assert_eq!(prop_list(node, P_KINDS), Vec::<String>::new());

        assert_eq!(reconstruct(&g).expect("reconstruct"), spec);
    }

    #[test]
    fn pm25_roundtrips_through_the_graph() {
        let spec = pm25();
        assert_eq!(reconstruct(&decompose(&spec)).expect("reconstruct"), spec);
    }

    #[test]
    fn the_ramen_composition_roundtrips_through_the_graph() {
        let spec = parse_spec(examples::INSECT_TRAP).expect("the insect-trap example parses");
        assert_eq!(reconstruct(&decompose(&spec)).expect("reconstruct"), spec);
    }

    #[test]
    fn facets_and_unit_annotations_survive_the_roundtrip() {
        let spec = parse_spec(
            r#"{
              "framework": "actors",
              "justification": "a battery-powered logger",
              "board": { "chip": "esp32c6", "bsp": "", "hal": "" },
              "resources": [ { "name": "sht20", "role": "sensing.temperature", "via": "library", "bus": "i2c", "address": "0x40" } ],
              "units": [
                { "id": "sht20", "kind": "component", "role": "driver", "source": "stub",
                  "bus": "i2c", "provides": "temperature" },
                { "id": "logger", "kind": "actor", "message": "Tick", "uses": ["sht20"],
                  "state": "the last sample", "sends_to": ["uplink"],
                  "sleeps": true, "wake": "timer@60s", "storage_role": "sink" },
                { "id": "uplink", "kind": "actor", "message": "Batch", "network_role": "uplink" }
              ],
              "wiring": [ "logger -> uplink" ],
              "power": { "budget_mah": 2000, "target_days": 30 },
              "storage": { "medium": "flash", "retention": "until_uploaded" },
              "network": { "transport": "wifi", "provision": "softap" },
              "security": { "requires": ["tls", "encrypted_nvs"] }
            }"#,
        )
        .expect("the facet example parses");

        let g = decompose(&spec);
        assert_eq!(count(&g, node::FACET), 4);
        for kind in ["power", "storage", "network", "security"] {
            assert!(
                g.nodes
                    .iter()
                    .any(|n| n.node_type == node::FACET && n.name == kind),
                "there is a '{kind}' facet node"
            );
        }
        assert_eq!(reconstruct(&g).expect("reconstruct"), spec);
    }

    /// **Which board survives the graph.** `chip` and `bsp` cannot stand in for it — two boards of one
    /// family share both, and the resources are resolved against the board — so the catalogue id is a
    /// property of the board node like any other fact it carries.
    #[test]
    fn the_boards_id_roundtrips_through_the_graph() {
        let spec = pm25();
        assert_eq!(
            spec.board.board, "m5stack-core-s3",
            "the worked example names the board its resources are resolved against"
        );
        let again = reconstruct(&decompose(&spec)).expect("reconstruct");
        assert_eq!(again.board.board, "m5stack-core-s3");
        assert_eq!(again, spec);
    }

    /// **The board's build facts survive the graph.** A design's `sdkconfig` lines are what the
    /// generator writes into the generated `sdkconfig.defaults`; dropping them on a graph round trip
    /// would drop the revision floor the design states — the exact loss the field exists to stop.
    #[test]
    fn the_boards_sdkconfig_survives_the_graph() {
        let mut spec = pm25();
        assert!(
            spec.board.sdkconfig.is_empty(),
            "the worked example states none, so an ordinary board's graph is unchanged"
        );
        spec.board.sdkconfig = vec![
            "CONFIG_ESP32P4_SELECTS_REV_LESS_V3=y".to_string(),
            "CONFIG_ESP32P4_REV_MIN_100=y".to_string(),
        ];

        let graph = decompose(&spec);
        let board = graph
            .nodes
            .iter()
            .find(|n| n.node_type == node::BOARD)
            .expect("the board node");
        assert_eq!(
            prop_list(board, P_SDKCONFIG),
            spec.board.sdkconfig,
            "the facts are a property of the board node"
        );

        let again = reconstruct(&graph).expect("reconstruct");
        assert_eq!(again.board.sdkconfig, spec.board.sdkconfig);
        assert_eq!(again, spec);
    }

    /// **The wire contract survives the graph.** The service and the characteristics are the
    /// product's own statement of what a phone talks to; a decomposition that dropped them would
    /// re-render `composition.spire` without the contract the gate insists on.
    #[test]
    fn a_ble_wire_contract_roundtrips_through_the_graph() {
        let spec = parse_spec(
            r#"{
              "framework": "actors",
              "justification": "a reading published over Bluetooth",
              "board": { "chip": "esp32p4", "bsp": "", "hal": "" },
              "resources": [ { "name": "sht20", "role": "sensing.temperature", "via": "library", "bus": "i2c", "address": "0x40" } ],
              "units": [
                { "id": "sht20", "kind": "component", "role": "driver", "source": "existing",
                  "bus": "i2c", "provides": "temperature" },
                { "id": "hub", "kind": "actor", "message": "Reading", "uses": ["sht20"] }
              ],
              "wiring": [],
              "network": {
                "transport": "ble",
                "ble": {
                  "service": { "uuid": "5e660000-0000-4000-8000-000000000001", "name": "sht20-remote" },
                  "characteristics": [
                    { "name": "reading", "uuid": "5e660000-0000-4000-8000-000000000010",
                      "direction": "notify", "messages": ["Reading"] }
                  ]
                }
              }
            }"#,
        )
        .expect("the BLE example parses");

        let g = decompose(&spec);
        assert!(
            g.nodes
                .iter()
                .any(|n| n.name == "network" && prop(n, P_BLE).is_some()),
            "the network facet carries the wire contract"
        );
        assert_eq!(reconstruct(&g).expect("reconstruct"), spec);
    }

    /// **The resources layer survives the graph.** `reconstruct(decompose(spec)) == spec` is a hard
    /// property of this module, and the devices an application *declares* are part of its spec — a graph
    /// that dropped them would re-render `composition.spire` without the application's own hardware, and
    /// take the rule that a `uses` reaches a declared device with it.
    #[test]
    fn declared_resources_roundtrip_through_the_graph() {
        let spec = parse_spec(
            r#"{
              "framework": "actors",
              "justification": "a PM2.5 meter whose sensor the application adds",
              "board": { "chip": "esp32s3", "bsp": "m5stack_core_s3", "hal": "m5unified" },
              "resources": [
                { "name": "display", "role": "media.display", "via": "board" },
                { "name": "pmu", "role": "power.pmu", "via": "board", "address": "0x34" },
                { "name": "sps30", "role": "sensing.particulate", "via": "library",
                  "bus": "grove.a", "address": "0x69" }
              ],
              "units": [
                { "id": "sps30", "kind": "component", "role": "driver", "source": "stub",
                  "bus": "i2c", "provides": "PM1/2.5/4/10 readings" },
                { "id": "sampler", "kind": "actor", "message": "Tick", "uses": ["sps30", "display"],
                  "state": "the last reading", "sends_to": ["uplink"] },
                { "id": "uplink", "kind": "actor", "message": "Batch", "state": "the last batch" }
              ],
              "wiring": [ "sampler -> uplink" ]
            }"#,
        )
        .expect("the resources example parses");

        let g = decompose(&spec);
        assert_eq!(count(&g, node::RESOURCE), 3);
        assert_eq!(edge_count(&g, edge::HAS_RESOURCE), 3);
        assert!(
            g.nodes
                .iter()
                .any(|n| n.node_type == node::RESOURCE && n.name == resource_node("sps30")),
            "a resource hangs off the anchor under a namespaced key, so a `uses` of a board part resolves"
        );
        // The two devices with no component of their own are reached through their resource nodes:
        // `display` is a board part, and the traversal has to land somewhere.
        assert!(
            g.edges.iter().any(|e| e.predicate == edge::USES
                && e.from_name == "sampler"
                && e.to_name == resource_node("display")),
            "a `uses` of a board part points at the part's node, not at a name nobody wrote"
        );
        // `sps30` is both a declared resource and the component that drives it. The unit wins — the same
        // order `validate` resolves a `uses` in — so the projection lands on the component, not on the
        // resource node next to it.
        assert!(
            g.edges.iter().any(|e| e.predicate == edge::USES
                && e.from_name == "sampler"
                && e.to_name == "sps30"),
            "a name that is a unit and a resource is the unit"
        );
        assert_eq!(reconstruct(&g).expect("reconstruct"), spec);
    }

    #[test]
    fn reconstruct_errors_on_a_missing_anchor() {
        let err = reconstruct(&CompositionGraph::default()).unwrap_err();
        assert!(err.contains("no composition anchor"));
    }

    fn pm25_record() -> DesignRecord {
        DesignRecord::now(&pm25(), DesignSource::Model, 1)
    }

    #[test]
    fn the_design_record_attaches_without_disturbing_the_composition() {
        let spec = pm25();
        let mut g = decompose(&spec);
        let record = DesignRecord::now(&spec, DesignSource::Answers, 3);
        attach_design_record(&mut g, &record);

        assert_eq!(
            count(&g, node::DESIGN_RECORD),
            1,
            "one record per composition"
        );
        assert!(
            g.edges
                .iter()
                .any(|e| e.predicate == edge::HAS_DESIGN_RECORD && e.from_name == ROOT),
            "the record hangs off the anchor"
        );

        // The point of attaching it to the *same* graph: the composition read back is untouched.
        assert_eq!(reconstruct(&g).expect("reconstruct"), spec);
        assert_eq!(
            reconstruct_design_record(&g).expect("the record reads back"),
            Some(record)
        );
    }

    #[test]
    fn every_design_source_round_trips_through_its_node() {
        for source in [
            DesignSource::Answers,
            DesignSource::CompositionFile,
            DesignSource::Model,
        ] {
            let spec = pm25();
            let mut g = decompose(&spec);
            let record = DesignRecord::now(&spec, source, 1);
            attach_design_record(&mut g, &record);
            let back = reconstruct_design_record(&g)
                .expect("the record reads back")
                .expect("there is a record");
            assert_eq!(
                back.decision.source,
                source,
                "{} did not round-trip",
                source.as_str()
            );
            // The mirrored framework/justification make the record read as one statement.
            assert_eq!(back.framework, spec.framework);
            assert_eq!(back.justification, spec.justification);
        }
    }

    #[test]
    fn the_door_a_scaffold_records_is_stated_or_read_off_the_tree() {
        // A caller that says which door its design came through is believed — including when the tree
        // also decided, because only the caller knows whether it read this project's own file.
        for stated in [
            DesignSource::Answers,
            DesignSource::CompositionFile,
            DesignSource::Model,
        ] {
            assert_eq!(
                DesignSource::accepted(Some(stated), false),
                Some(stated),
                "a stated door survives a tree that decided nothing"
            );
            assert_eq!(
                DesignSource::accepted(Some(stated), true),
                Some(stated),
                "and one that decided: the door is not recoverable from the spec"
            );
        }

        // Nothing stated, over a tree whose own `composition.spire` was the design that got written:
        // the file decided, which the leg knows because it dropped the caller's copy.
        assert_eq!(
            DesignSource::accepted(None, true),
            Some(DesignSource::CompositionFile),
            "a tree that decided is read off the tree"
        );

        // Nothing stated, over a tree that decided nothing: no record at all. The composition is still
        // stored; what is not invented is a door — `answers` and `model` are the reader's distinction.
        assert_eq!(
            DesignSource::accepted(None, false),
            None,
            "an unstated door is not guessed at"
        );
    }

    #[test]
    fn a_record_ratifies_the_composition_it_was_decided_from() {
        let spec = pm25();
        let record = DesignRecord::now(&spec, DesignSource::Answers, 1);

        assert!(record.ratifies(&spec));
        let fresh = freshness(Some(&record), &spec);
        assert_eq!(fresh, DesignFreshness::Current);
        assert!(fresh.is_current());
        assert!(fresh.is_recorded());
    }

    #[test]
    fn a_record_ratifies_a_reserialized_copy_of_the_same_design() {
        // The fingerprint is over the canonical JSON, so a second read of the same file — the ordinary
        // way a spec reaches this module — is the same design and must not read as stale.
        let text = crate::build::application_spec::examples::PM25_METER;
        let a = parse_spec(text).expect("parses");
        let b = parse_spec(text).expect("parses");
        assert_eq!(fingerprint(&a), fingerprint(&b));
        assert!(DesignRecord::now(&a, DesignSource::Model, 1).ratifies(&b));
    }

    #[test]
    fn no_record_is_absent_rather_than_stale() {
        let fresh = freshness(None, &pm25());
        assert_eq!(fresh, DesignFreshness::Absent);
        assert!(!fresh.is_current());
        assert!(
            !fresh.is_recorded(),
            "absent is 'no decision', not a stale one"
        );
    }

    #[test]
    fn editing_the_composition_makes_the_record_stale() {
        let spec = pm25();
        let record = pm25_record();

        // The supported way to change a design: edit it. One line is enough to invalidate the record,
        // which is the whole point — a reader must never be told the old decision still stands.
        let mut edited = spec.clone();
        edited.justification = "a second look at the same product".to_string();

        assert!(!record.ratifies(&edited));
        match freshness(Some(&record), &edited) {
            DesignFreshness::Stale { recorded, current } => {
                assert_eq!(
                    recorded, record.decision.fingerprint,
                    "the fingerprint it was decided from"
                );
                assert_eq!(current, fingerprint(&edited), "the one in the graph now");
                assert_ne!(recorded, current);
            }
            other => panic!("an edited composition must read as stale, got {other:?}"),
        }
        // …and the same record still ratifies the composition it *was* decided from, so staleness is
        // about the composition and not about the record having gone off on its own.
        assert!(record.ratifies(&spec));
    }

    #[test]
    fn the_fingerprint_is_order_exact_and_framework_sensitive() {
        let spec = pm25();

        let mut reordered = spec.clone();
        reordered.units.swap(0, 1);
        assert_ne!(
            fingerprint(&spec),
            fingerprint(&reordered),
            "the order of the units is part of the design"
        );

        let mut other_framework = spec.clone();
        other_framework.framework = ApplicationFramework::Ramen;
        assert_ne!(
            fingerprint(&spec),
            fingerprint(&other_framework),
            "the framework is the first thing a design decides"
        );

        assert_eq!(fingerprint(&spec), fingerprint(&spec.clone()));
    }

    #[test]
    fn a_broken_design_record_is_refused_rather_than_read_as_no_record() {
        // A composition carries no record until a design is decided — that is `Ok(None)`, not an error.
        assert_eq!(
            reconstruct_design_record(&decompose(&pm25())),
            Ok(None),
            "an undecided composition has no record"
        );

        let mut g = CompositionGraph::default();
        g.nodes.push(
            CompositionNode::new(node::DESIGN_RECORD, DESIGN_RECORD_NAME)
                .with(P_FRAMEWORK, json!("actors"))
                .with(decision::prop::SOURCE_KIND, json!("model"))
                .with(decision::prop::DECIDED_AT, json!("2026-10-01T00:00:00Z")),
        );
        let err = reconstruct_design_record(&g).unwrap_err();
        assert!(err.contains("fingerprint"), "{err}");

        // A source the tool does not know is a refusal too, never a pass-through: an unreadable
        // provenance is worse than none, because a reader trusts it.
        g.nodes[0] = CompositionNode::new(node::DESIGN_RECORD, DESIGN_RECORD_NAME)
            .with(P_FRAMEWORK, json!("actors"))
            .with(decision::prop::SOURCE_KIND, json!("vibes"))
            .with(decision::prop::DECIDED_AT, json!("2026-10-01T00:00:00Z"))
            .with(decision::prop::FINGERPRINT, json!("deadbeefdeadbeef"));
        let err = reconstruct_design_record(&g).unwrap_err();
        assert!(err.contains("vibes"), "{err}");
    }
}
