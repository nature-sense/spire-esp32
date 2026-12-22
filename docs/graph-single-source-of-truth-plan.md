# The graph is the single source of truth for a component spec

Status: **Phases 1–4 landed** — graph-native spec version history, diff and rollback; the file is a
projection and is no longer read as a source (the one-way import is the only read of it left); the copy
says `generated — do not edit`, a suite with no store checks it is its own canonical render, and
`make verify-components` checks it against `render(graph)` where a store is at hand. Phase 5 is
planned. This continues `docs/graph-authoritative-scaffold-plan.md`, whose authority table already puts
the component spec in the graph and the rendered `SPIRE.component.yaml` in the "projection" row.

## The decision

A component's spec lives in the graph, full stop. `SPIRE.component.yaml` is a **regenerated read-only
export** written into git so a person can open a component directory and read what it is supposed to
be. It is never an editable peer source, and the history, diff and rollback that a version-control
workflow used to get from editing the file are now the graph's own.

The authority table this plan continues:

| Thing | Authority | Why |
|---|---|---|
| `description`, `provides`, `invariants`, `device`, `facts` | the **graph** | spec prose/device/facts/roles |
| `kconfig`, `seam`, `host_test_requires` | the **catalogue** (`Row.requirements`) | the scaffold applies them where it builds |
| the rendered `SPIRE.component.yaml` | **a projection** | written from the graph, compared to the graph |
| **history / diff / rollback** | **the graph** | the graph owns versions of the spec (this plan) |

## The problem: the file wore three hats

The reads are already graph-authoritative — `load_component_spec` returns `Ok(None)` when there is no
anchor in the graph and never consults the file. But two paths still treat the file as a source *(both
are inverted as of Phase 2; the names here are the ones they had before it)*:

1. **`component_persist::implied_component_spec`** — the fallback used when minting or backfilling a
   component reads `SPIRE.component.yaml` and believes it, so the file can still seed a graph record.
2. **`component_provenance`** — the copy comparison and repair paths (`read_copy`,
   `record_disagreements`, `audit_component`, `repair_component`) compare the file to the graph and
   refuse a repair when they disagree.

The conflict is not that the file carries data — it is that it wears three hats at once: rendered
projection (write-only output), fallback source (read by `implied_component_spec`), and hand-editable
file (edited by people and then reconciled by `component_provenance`). A rendered projection cannot
also be a source without making "the file and the graph disagree" an unresolvable question about which
one is right.

The inversion: **"file and graph disagree → refuse repair"** becomes **"file is stale → regenerate
idempotently"**. A hand edit is no longer a competing record to be reconciled; it is an explicit
one-way import (Phase 3).

## Phases

### Phase 1 — graph-native history / diff / rollback *(landed)*

The graph already holds the raw material: a per-store `rendered` copy on the anchor, the `EditRecord`
nodes for code edits, the `design_record` with `Decision.version` + fingerprint, and design freshness.
What was missing was an **API**: each `store_component_spec` overwrites the anchor (the store's
`merge_node` is a delete-and-reinsert), so the previous spec content was not queryable.

Landed: `component_history.rs` appends a **version record** (`node_type = "idf_component_version"`,
`subtype = "spec_version"`) on every `store_component_spec`. A version record carries the version
number, the rendered YAML at that version, its fingerprint, a one-line summary and the timestamp —
appended, never rewritten. Recording an **identical** spec is a no-op (idempotency), matching the
"regenerate idempotently" rule.

Public surface:

- `record_component_version(graph, library, spec) -> Result<u32, String>` — called by
  `store_component_spec`; returns the version number (existing if the content is unchanged).
- `list_component_versions(graph, library, name) -> Result<Vec<ComponentVersion>, String>` — newest
  first.
- `diff_component_versions(graph, library, name, from, to) -> Result<VersionDiff, String>` — the
  changed lines between two rendered YAML projections (LCS line diff).
- `rollback_component_spec(graph, library, name, target_version, source) -> Result<ComponentSpec, String>`
  — restores an old version **as a new version** (a revert, not a reset), re-storing and re-deciding
  it so a rollback can itself be rolled back.

Tests pin: distinct stores append versions in order; an identical re-store does not; a rollback
restores the old spec as the next version and keeps the chain; a diff reports only the changed lines.

### Phase 2 — stop reading the file as a source *(landed)*

- `implied_component_spec` mints from the manifest (`CMakeLists.txt` kind) and the catalogue row only;
  it no longer reads `SPIRE.component.yaml`. The one read that remains is an **explicit, one-way
  import** — `component_persist::imported_component_spec`, called by `backfill_component_spec` when the
  graph holds no record yet, so a copy left by a store-less flow reaches the graph once and never
  again. The import drops the facts the store refuses (another part's page) rather than the record.
- The provenance copy-drift finding is gone: `record_disagreements`, `states_everything` and the
  field-by-field comparison are deleted, and `problems` is `provenance_problems` alone. What replaced
  them is `component_provenance::stale_projection(root, name, stored)` — a copy that is not
  `render(stored)` (or not this component's spec at all) is **stale**, not a disagreement.
- `repair_component` treats stale as a correction (`RepairKind::Render`): a sound record projects over
  its copy, idempotently, and a record it cannot make followable is refused instead of projected.
  `RepairKind::Adopt` and `SpecOrigin::File` are gone — the graph is authority, never the copy's words.
- `CopyState` (`Absent` / `Broken` / `Spec`) remains the seam for the projection role, now carrying
  the bytes a regenerate compares.

### Phase 3 — store-less import is explicit *(landed)*

The mechanism this phase names landed with Phase 2's import, and there is no path left that renders
a projection the graph does not hold:

- **The only read of the copy is the import.** `component_persist::imported_component_spec` is called
  by `backfill_component_spec` alone, and only when `load_component_spec` answers `None`; the record
  it stores is decided `ComponentSource::Stub` whatever the copy said about itself.
- **Every write of the copy follows a successful store.** `idf_add_component`
  (`build_manager.rs`), `idf_component_edit` and each `component_provenance::repair_component` branch
  write `SPIRE.component.yaml` inside the `Ok` arm of `store_component_spec`; a store that refuses
  leaves the file untouched and reports `spec_error` / a refusal. A component whose store could not
  be written therefore leaves **no** copy to import later — the tree's implied spec is what a first
  edit backfills from.
- **A library is not store-less.** `CoordinatorActor::component_graph_for` resolves the library's own
  store at `<library>/.spire/data`, so Foundation's add/backfill/fill/repair all write a record. The
  store-less case the phase was written for is the fallback, not the flow: a library that could not
  be initialised falls back to the project graph, the store write fails, and nothing is projected.

**Nothing reads the copy any more.** The last read that remained was `idf_projects::component_provides`,
which answered a library's capability paths out of the file for `library_facts` and the compose prompt,
because it held no store handle. It asks the library's store now —
`component_persist::load_component_spec`, scoped by `edit_history::library_name` — and `library_facts`
takes the graph handle the caller resolved from the root. The tree still answers what a library has and
what each component's kind is (the kind is the manifest's own statement of itself); the record answers
what it `provides`, because that is prose a person wrote. A component the graph holds no record for
provides nothing: a `SPIRE.component.yaml` beside it is a projection of a record that does not exist,
and reading it would be reading the file as the source again.

### Phase 4 — CI generated-file check *(landed)*

Two halves, one with a store and one without:

- **The marker**: `component_spec::RENDERED_MARKER` is the first two lines of every render — `# generated
  — do not edit` and a line saying the memory graph is the record. `parse_yaml` skips comments, so the
  marker is a line of the projection and not a field; it lives in `render_yaml` rather than in the
  writer, so a copy that lacks it is not the file the graph renders and is regenerated over
  (`RepairKind::Render`). All 14 shipped copies carry it.
- **The no-graph half**: `every_shipped_copy_is_the_render_of_the_record_it_states`
  (`tests/component_spec_tests.rs`) asserts that every `idf/components/*/SPIRE.component.yaml` is
  byte-for-byte `render_yaml` of the record it states, so a hand-wrapped line, a reordered key or a
  missing marker fails the suite. It cannot see a hand edit that keeps canonical bytes — the record
  behind the file is the store's, and the suite has no store.
- **The graph half**: `component_provenance::stale_projections(mg_tx, root)` answers, for every
  component of a library, the copies that are not `render(stored)` (the `stale_projection` sentence), the
  copies that state a record the graph does not hold, and the records that cannot be read; a component
  with no copy and shipped components are left out. `examples/reconcile_component_specs.rs --verify`
  prints it and fails the run on any entry, and `make verify-components` runs it over a copy of
  `idf/.spire/data`. Nothing is written: a stale copy is regenerated by `SPIRE_REPAIR=1`, one
  correction per component per run.

### Phase 5 — generalize *(planned)*

- Apply the same projection rule to the other file+graph pairs (compositions, boards, catalogue rows)
  once component specs prove the pattern. Scope still to confirm.

## The risk, said plainly

The file projection is **lossy**: it carries the spec only, not the decisions, history or
embeddings. So it can never be promoted back to a source. That is the point — it is an export, and the
graph keeps everything the export could not.
