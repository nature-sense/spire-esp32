# The graph structure — stores, nodes, edges and version chains

<!--
  One page for what spire-esp32 actually writes into SeleneDB: which store an entity lives in, what
  node types and edges make it up, and where its history lives. It is a map, not a specification —
  each section names the module that owns the shape, and the shapes named here are the constants in
  those modules, not a second description of them.

  Companions: `docs/composition-format.md` is the format of the design and carries the full diagram
  of an example composition (§"The graph the composition becomes"); `docs/glossary.md` says what
  *library*, *component*, *unit*, *resource* mean; `docs/graph-single-source-of-truth-plan.md` is the
  reasoning behind the graph being the source of truth and the files its projections.

  Every claim here resolves under `crates/spire-esp32/` or `crates/spire-core/`, so it can be checked
  against the tree and corrected in the same commit as the code it describes.
-->

The application holds its state in **three SeleneDB instances** (each one WAL + `snapshot.N.snap`,
each owned by its own `MemoryGraphActor` and taking one exclusive writer lock). They are separate
directories, separate writers, and separate version sequences; the only thing that joins two of them
is a property naming the other side's key.

```mermaid
flowchart LR
  subgraph project["project graph — memory_graph_tx — &lt;root&gt;/.spire/data"]
    P["idf_composition · design records<br/>idf_composition_version chain<br/>build graph: Module / EditRecord / Diagnostic"]
  end
  subgraph library["library store — library_graph_tx — &lt;library root&gt;/.spire/data"]
    L["idf_component · design records<br/>idf_component_version chain<br/>spec (the project's own spec)"]
  end
  subgraph knowledge["KnowledgeStore — knowledge_graph_tx — ~/.spire/{app}/knowledge"]
    K["rag_domain · rag_source · rag_chunk · rag_entity · rag_provenance<br/>registry: Platform · Capability · Pin · Device"]
  end
```

| store | actor sender | directory | holds |
| --- | --- | --- | --- |
| project graph | `memory_graph_tx` (`ffi.rs`) | `<project root>/.spire/data` | the composition (`idf_composition`), its design record and version chain, and the build graph: diagnostics, the `Module` → `EditRecord` edit history |
| library store | `library_graph_tx` (`ffi.rs`) | `<library root>/.spire/data` | the vendored `idf/` library's component records (`idf_component`), their design records and version chains, and the `spec` store |
| KnowledgeStore | `knowledge_graph_tx` (`ffi.rs`) | `config::knowledge_dir()` = `~/.spire/{app}/knowledge`, overridable by `SPIRE_KNOWLEDGE_DIR` | the RAG data plane and the board/chip/capability registry; user-level and shared across projects |

Two rules pick the store, and both are the coordinator's, never the caller's:

- **The library store is opened lazily and only for the library's own root.**
  `CoordinatorActor::component_graph_for` (`actors/coordinator.rs`) returns `library_graph_tx` when the
  root canonicalises to `library::library_root()` and is *not* the currently open project; everything
  else — including a project that happens to be its own library — is the project graph. A store that
  cannot be opened falls back to the project graph rather than refusing to answer.
- **The KnowledgeStore is never the project graph.** `ffi.rs` opens it beside `memory_graph_tx`;
  `rag_domain`/`rag_source`/`rag_chunk`/`rag_entity` live there, and the project graph keeps only
  provenance.

## The envelope every node and edge shares

```mermaid
flowchart TB
  subgraph node["AttrNode"]
    n_id["id: String — uuid v4"]
    n_type["node_type: String<br/>(idf_component · idf_composition · idf_component_version · …)"]
    n_sub["subtype: Option&lt;String&gt;<br/>(anchor · device · role · fact · design_record · …)"]
    n_name["name: String — scoped {scope}::{logical}"]
    n_desc["description: Option&lt;String&gt;"]
    n_props["properties: HashMap&lt;String, Value&gt;<br/>scalars verbatim; arrays/objects under the 'json_' prefix"]
    n_meta["created_at · updated_at · version: u32<br/>embedding_id: Option&lt;String&gt;"]
  end
  subgraph edge["GraphEdge"]
    e_id["id: String — uuid v4, one per create"]
    e_type["edge_type: RelationshipType<br/>(a named variant, or Custom(String))"]
    e_ends["from_id → to_id"]
    e_meta["properties · weight · created_at"]
  end
```

Facts about the envelope that shape every subgraph below:

- **Names are scoped.** `graph_io::mem_name(scope, logical)` is `{scope}::{logical}` — the library
  store scopes by `{library}`, the composition by the project name, a component's children by
  `{library}::{component}`. `graph_io::un_mem_name` is the inverse and returns `None` for a name
  outside the scope, so a decomposition never picks up another scope's node.
- **`name` and `description` are reserved.** The AttrNode store's `BASE_KEYS` silently drops a
  *property* of either name, which is why the component rides on `component`, the one-line summary on
  `summary`, and why the fill prose is the anchor's `description` field rather than a property.
- **Complex properties are JSON strings.** `graph_io::encode_props` writes arrays and objects under
  the `json_` prefix and `decode_props` parses them back, so the open property map loses no structure.
- **`AttrNode.version` is a counter, not a design version.** It is the partial-update counter: an
  update bumps `node.version + 1` (`memory_graph.rs`). The domain writes mostly bypass it —
  `graph_io::merge_node` is a delete-and-reinsert — so a re-stored anchor comes back at `version: 1`.
  Every version a person sees in the UI is domain-level (`Decision.version`, the version chains).
- **Edges are append-only.** There is no `updated_at` and no `version` on a `GraphEdge`, and a re-store
  that re-writes the same predicate from the same node appends a second edge rather than replacing the
  first — which is why a reader wanting *the* link dedupes (`load_composition_graph`,
  `load_component_freshness`).
- **Predicates are named variants where a query must reach them.** `RelationshipType::Provides`,
  `HasEdit`, `Realizes`, `Via`, `Carries`, `Pins`, `Devices`, `Role` are enum variants; the
  `component_spec` / `composition_graph` predicates (`HAS_DEVICE`, `PROVIDES`, `HAS_FACT`,
  `HAS_DESIGN_RECORD`, `HAS_UNIT`, …) are `Custom(String)`, matched through the `edge::` constants
  rather than by a `match` arm. Mind the near-collision: `RelationshipType::Provides` is the
  *capability* edge (a chip provides `media.display`), while `component_spec::edge::PROVIDES` is the
  component's anchor → role edge — two different predicates whose text differs only in case.

## The component record — `idf_component`

A component is one anchored decomposition in the library store (`component_spec.rs`). Every node of
it has `node_type = "idf_component"`, a `subtype` naming its role in the decomposition, and a scoped
name `{library}::{component}::{logical}`:

| subtype | `name` | holds |
| --- | --- | --- |
| `anchor` | `…::component` | `component` · `kind` · `invariants` (json) · `kconfig` · `host_test_requires` · `seam` (only when there is one) · `version` = 1 · `rendered`; `description` = the fill prose |
| `device` | `…::device` | `part` · `bus` · `address` (optional) — the device behind the driver |
| `role` | `…::role.N` | `path` · `order` = N — one capability path the component provides |
| `fact` | `…::fact.N` | `corpus` · `source` · `order` = N — one corpus document the spec stands on |
| `design_record` | `…::component_design_record` | the shared `Decision<ComponentSource>`: `source` (the door), `version`, `decided_at`, `fingerprint`; plus `component`, `kind`, `summary` mirrors |

Children also carry a `logical` property (the pre-scope name, `role.0`, …), so a reader can map a
stored node back to its place in the decomposition without parsing the scoped name.

```mermaid
flowchart TB
  subgraph spec["one component — node_type = 'idf_component'"]
    anchor["anchor (component)<br/>component · kind · invariants · kconfig<br/>host_test_requires · seam? · version=1 · rendered"]
    dev["device? — part · bus · address"]
    r0["role.0 — path · order=0"]
    rN["role.N — path · order=N"]
    f0["fact.0 — corpus · source · order=0"]
    rec["design_record<br/>Decision: source · version · decided_at · fingerprint"]
  end

  anchor -->|HAS_DEVICE| dev
  anchor -->|PROVIDES| r0
  anchor -->|PROVIDES| rN
  anchor -->|HAS_FACT| f0
  anchor -->|HAS_DESIGN_RECORD| rec

  subgraph chain["version chain — node_type = 'idf_component_version', subtype = 'spec_version'"]
    v1["{library}::{component}::v1<br/>spec_version · fingerprint · rendered · summary"]
    v2["… ::v2 — same shape, appended"]
  end
```

Two writers, deliberately separate:

- `decompose(spec)` produces **anchor + device + roles + facts only**; it decides nothing.
- `store_component_spec` merges those nodes (scoped), writes the predicates the decomposition states
  (`HAS_DEVICE`, `PROVIDES`, `HAS_FACT`), **prunes** every `idf_component` child of the scope the new
  decomposition no longer states — sparing `design_record`, which is the decision, not part of the
  spec — and then calls `record_component_version`.
- `store_component_record` attaches the `design_record` afterwards and links it with
  `HAS_DESIGN_RECORD`. A component that was backfilled from the tree has a spec and no record, which
  is how "not yet decided" is spelled.

**The version chain is a sibling `node_type`, not an edge.** `component_history` appends one
`idf_component_version` / `spec_version` node per store, named `{library}::{component}::v{n}`, carrying
`component`, `library`, `spec_version`, `summary`, `rendered` (the `SPIRE.component.yaml` at that
version) and `fingerprint`. It hangs off nothing: it is found by the `component`/`library`
*properties*, so the spec's child-pruning cannot reach it and a spec read cannot mistake it for a
child. `record_component_version` is idempotent — when the latest version already carries this
fingerprint, nothing is appended and that number is returned — and `rollback_component_spec` restores
an old version by re-storing and re-deciding it **as the next version**, so the version rolled back
from stays in the chain.

## Edit history — `Module` → `has_edit` → `EditRecord`

On the **project graph** (`build/edit_history.rs`), not the library store: an edit run happens against
an open project, so its note is as persistent as the project graph is.

```mermaid
flowchart LR
  mod["Module  (subtype 'idf_component')<br/>name {library}::{component}<br/>component · library"]
  e1["EditRecord  (subtype 'idf_component_edit')<br/>name {library}::{component}::{uuid}<br/>instruction · success · verified · up_to_date<br/>chip_build · files_changed · files_reverted<br/>files_skipped · caveats"]
  e2["EditRecord — a later run, a new uuid"]
  mod -->|"has_edit · RelationshipType::HasEdit"| e1
  mod -->|has_edit| e2
```

- The `Module` node is the **stable spine** — one per edited component, found by `component`/`library`
  before it is created, so records accrete on one node instead of floating free.
- Each `EditRecord` is one `idf_component_edit` run: the instruction verbatim, the gate's verdict, the
  files listed as JSON arrays (a complex property comes back an array to iterate, not a string to take
  apart). Its `description` is the instruction's first line.
- The edge is the traversal ("this component's history") rather than a scan, and it is append-only: a
  re-run is a new node and a new edge, never an overwrite — "we asked for this twice and twice
  nothing moved" is the fact a single overwritten note would destroy.
- The whole write is **best-effort**: by the time it runs the edit has passed its gate, so a closed
  store costs a note, not the edit.

## The composition — `idf_composition`

Same shape as the component record, one level up (`composition_graph.rs`, `composition_persist.rs`,
`composition_history.rs`). The anchor is named `{project}` and carries `version` = 1 and `composition`
(the rendered `composition.spire` review copy); every other node is `{project}::{logical}` and carries
`logical`. The full worked example — thirteen nodes of `env-sensor`, the containment edges and the
wiring edges side by side — is in `docs/composition-format.md` §"The graph the composition becomes".

```mermaid
flowchart TB
  anchor["anchor — framework · justification · wiring list<br/>description = whole-application prose · composition (rendered)"]
  board["board — catalogue id · chip · bsp · hal · sdkconfig"]
  res["resource.* — roles · via · bus · address  (a device, not a driver)"]
  facet["facet — power / storage / network / security"]
  unit["component / actor / stage — one per unit"]
  mset["message_set.* — fields or kinds"]
  msg["message.* — a bare message type, deduped by name"]
  rec["design_record — the Decision that ratified the composition"]

  anchor -->|HAS_BOARD| board
  anchor -->|HAS_RESOURCE| res
  anchor -->|HAS_FACET| facet
  anchor -->|HAS_UNIT| unit
  anchor -->|HAS_MESSAGE_SET| mset
  anchor -->|HAS_DESIGN_RECORD| rec

  unit -.->|USES| res
  unit -.->|SENDS_TO| unit
  unit -.->|WIRED_TO| unit
  unit -.->|HAS_MESSAGE| msg
```

Containment leaves the anchor; wiring joins units to each other. A `USES` points at a unit, or at the
resource node when a board part has no unit of its own — which is why a `resource` and a
`message_set` hang off the anchor rather than off the board or a unit: they are the application's own
claims.

The version chain is `idf_composition_version` / `composition_version`, named
`{project}::composition::v{n}`, with `project`, `composition_version`, `summary`, `rendered` and
`fingerprint` — the same idempotent append as the component chain.

## The knowledge store — RAG data plane and registry

RAG nodes are written through the **open model**: `node_type = "Unknown"`, discriminated by `subtype`
(`spire_core::actors::rag_ingest`). They live in the KnowledgeStore only; the project graph keeps
provenance edges.

```mermaid
flowchart TB
  dom["rag_domain:{domain}<br/>— one per corpus, kept across re-ingests"]
  prov["rag_provenance:{domain}<br/>domain · corpus_version"]
  src["rag_source:{domain}:{source_id}<br/>status · chunks · files · corpus_version"]
  ch["rag_chunk:{sha256(domain:rel:index)[..16]}<br/>domain · source_path · source_type · chunk_index<br/>text · tokens · corpus_version · embedding_id"]
  ent["rag_entity:{hash}<br/>domain · entity_type · value · source_path · source"]
  rel["entity → entity<br/>Custom(relation) edge · domain · relation"]

  src -->|yields| ch
  ch -.->|"mentions — via the entity's source_path"| ent
  ent -->|relationship inference| rel
```

- **Chunk names are content-addressed** — `sha256(domain:rel:index)[..16]` — so an unchanged document
  merges onto the node it already has and a re-ingest cannot duplicate it.
- **Domains and provenance are per corpus**: `corpus_version_for(config)` hashes the ingest
  configuration; a `rag_provenance` node carries it so a reader can tell whether the store matches the
  corpus it was built from (the device-facts corpus the component specs stand on lives in the
  `device-facts` domain — `PROVENANCE.md` has the ingest record).
- **Re-ingest is a replace, not a merge**: the domain's `rag_source`, `rag_chunk` and `rag_entity`
  nodes are deleted first, and the `rag_domain` node is kept.
- Inferred relationships are `RelationshipType::Custom(relation)` edges between entity nodes, carrying
  `domain` and `relation`.

Beside the RAG plane the same store holds the **platform registry** — `Platform`, `Capability`, `Pin`
and `Device` node types seeded from `spire_core::subsystems::graph::memory_graph`, joined by
`realizes`, `via`, `carries`, `provides`, `pins`, `devices` and `role`. `capabilities.rs` is the read
side: it walks `board → realizes → capability → via → chip` and takes the values off the edges
themselves (`interface`, `cores`, `role`, …), so the resolved profile cannot disagree with what was
seeded.

## Where the versions live

Five different things are called a "version" in this codebase; they are not interchangeable:

| version | on | what it is |
| --- | --- | --- |
| `AttrNode.version` | every node | the envelope's partial-update counter (`apply_attr_updates` bumps it). The domain writes are `merge_node` = delete + reinsert, so a re-stored node comes back at 1 — not a design version |
| `Decision.version` | a `design_record` node | which decision, for this spec and this door, ratified the stored state |
| `spec_version` | an `idf_component_version` node | strictly increasing, 1-based, per component; the chain is the component's history |
| `composition_version` | an `idf_composition_version` node | the same, per project, for the design |
| `corpus_version` | `rag_provenance` / `rag_chunk` | a hash of the RAG ingest configuration, not a counter |

The change detector in every one of them is `decision::fingerprint` — the design record compares it
with the spec in the graph to say whether the record still stands (`DesignFreshness`), and the version
chains compare it with the latest node to stay idempotent.

## Where each claim above resolves

| claim | module |
| --- | --- |
| three stores, their senders and directories | `crates/spire-esp32/src/ffi.rs`, `actors/coordinator.rs` (`component_graph_for`), `spire-core/src/config.rs` (`knowledge_dir`) |
| envelope: `mem_name`, `encode_props`, `merge_node`, `store_node` | `crates/spire-esp32/src/graph_io.rs`; `spire-core/src/models/memory_graph.rs` (`AttrNode`, `GraphEdge`, `RelationshipType`) |
| component decomposition, `decompose` / `reconstruct` | `crates/spire-esp32/src/subsystems/project/component_spec.rs` |
| component persist, scope, pruning, design record | `crates/spire-esp32/src/subsystems/project/component_persist.rs` |
| component version chain, diff, rollback | `crates/spire-esp32/src/subsystems/project/component_history.rs` |
| edit history (`Module`, `EditRecord`, `has_edit`) | `crates/spire-esp32/src/build/edit_history.rs` |
| composition decomposition and persist | `crates/spire-esp32/src/subsystems/project/composition_graph.rs`, `composition_persist.rs` |
| composition version chain | `crates/spire-esp32/src/subsystems/project/composition_history.rs` |
| the shared `Decision` / `fingerprint` / `DesignFreshness` | `spire-core/src/decision.rs`, re-exported by `subsystems/project/decision.rs` |
| RAG nodes, chunk naming, re-ingest | `spire-core/src/actors/rag_ingest.rs` |
| board/capability registry and its read side | `spire-core/src/subsystems/graph/memory_graph.rs`, `crates/spire-esp32/src/capabilities.rs` |
