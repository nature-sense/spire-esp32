# The graph is the single source of truth for a component spec

Status: **Phases 1–4 landed, Phase 5 begun** — graph-native spec version history, diff and rollback; the
file is a projection and is no longer read as a source (the one-way import is the only read of it left);
the copy says `generated — do not edit`, a suite with no store checks it is its own canonical render, and
`make verify-components` checks it against `render(graph)` where a store is at hand. Phase 5a
(compositions) landed; Phase 5b landed the JSON record's own declaration and states what each remaining
pair is — boards, catalogue rows — with no code moved for either. This continues
`docs/graph-authoritative-scaffold-plan.md`, whose authority table already puts the component spec in
the graph and the rendered `SPIRE.component.yaml` in the "projection" row.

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

### Phase 5 — the pairs that follow *(compositions landed; the record's declaration landed; boards and catalogue rows stated, no code moved)*

The rule generalises, but not by copying the direction. A component's file had to stop being a source
because a rendered export cannot also be a record. A composition's file is an **authored** record on
purpose — a person writes `composition.spire`, comments and all, reviews it in a pull request, and every
door's rule is that a design changes by editing that file — so for that pair the projection rule applies
to the **derived** copies, and the authority table reads:

| Thing | Authority | Why |
|---|---|---|
| `composition.spire` | **the file** | a person authors it; the comments are half its value |
| `SPIRE.application.json` | **a projection** | rewritten from the parse whenever it disagrees (`read_application_and_sync_record`) |
| the graph's `idf_composition` decomposition | **a projection** | stored from the same spec by `store_composition_graph` |
| **history / diff / rollback** | **the graph** | `composition_history` (Phase 5a) |

"Convert the pair to a projection" was written assuming the file is the derived half. For compositions it
is the other way round, and inverting it would cost the one thing a composition has that a record cannot
hold: a person's own file, with their comments in it.

#### Phase 5a — a composition's history is the graph's *(landed)*

The anchor's `composition` property holds the **current** render, and the store's `merge_node` that keeps
it — and every decomposed node — is a delete-and-reinsert. So the graph knew a design only as it stood:
"what did this project state before the edit?" had no answer, and a rollback had nothing to rebuild from.

Landed: `composition_history.rs` appends a **version record** (`node_type = "idf_composition_version"`,
`subtype = "composition_version"`, named `{project}::composition::v{n}`) from every
`store_composition_graph`. A version carries the number, the rendered `composition.spire` at that version
(`render_composition`), its fingerprint (`decision::fingerprint` — the value a `DesignRecord`'s decision
carries for the same design, so a rollback to a decided version reads `Current` again), a one-line summary
and the timestamp — appended, never rewritten, and an identical re-store records nothing. They are their
own node type, so `load_composition_graph` never reads one back as part of the design.

Public surface:

- `record_composition_version(graph, project, spec) -> Result<u32, String>` — called by
  `store_composition_graph`; returns the version standing for that content, new or existing.
- `list_composition_versions(graph, project) -> Result<Vec<CompositionVersion>, String>` — newest first,
  scoped by the project.
- `diff_composition_versions(graph, project, from, to) -> Result<VersionDiff, String>` — the changed lines
  between two rendered compositions (the same LCS line diff the component history uses).
- `rollback_composition(graph, project, target_version) -> Result<ApplicationSpec, String>` — re-stores the
  old design **as the next version** (a revert, not a reset) and answers the spec; `composition.spire` is
  the person's file and is not written here.

Tests pin: distinct designs append versions in order and an identical re-store does not; two projects keep
two chains; a diff reports only the changed line; an absent version is refused by name; a rollback appends
the next version, keeps the one it rolled back from, and leaves the decomposition stating the restored
design; a version's fingerprint equals the decision's for the same design.

#### Phase 5b — the pairs that are not a design record *(the record's declaration landed; direction stated for the rest, no code moved)*

Two pairs are still open, and neither is a copy of Phase 1's move, because neither has a rendered copy on
disk to project: a **board** is a catalogue file that was never derived from anything, and a **catalogue
row** is Rust code with no file at all.

**Boards — the catalogue YAML is the record; the graph is the seed, and says two things about itself.**

| Thing | Authority | Why |
|---|---|---|
| `boards/*.yaml`, `chips/*.yaml`, `platforms/*.yaml` in the app's config dir | **the file** | written by `platform/write`, edited by a person; the pins and buses in it are authored facts no reader can derive |
| the `Platform` / `Capability` / `Pin` / `Device` nodes | **a projection** | `BootstrapPlatforms` deletes and rewrites them from the files on every seed (`spire-core/src/subsystems/graph/memory_graph.rs:3157`) |
| every build lookup | **the file** | `Platform::from_registry` reads the stores (`platform.rs:490`); `idf.rs`, `build_manager.rs`, `board_compat.rs` and the design gates all go through it |
| **history / diff / rollback** | **nothing** | the seed is delete-and-reinsert, and the catalogue lives in `~/.spire/<app>/boards`, which is not in git |

Two comments disagree about the same nodes, and the one a reader of the configuration screen trusts is
the wrong one:
`platforms/config` (`coordinator.rs:5424`) calls the graph "the canonical store — not the registry YAML,
which is only the seed", while `BootstrapPlatforms` deletes every platform node to make the graph "mirror
the registry exactly on every startup". The second is what the code does; the first is the sentence that
belongs to whoever moves this pair.

The move, when it is made: the file stays the record (as `composition.spire` does), the graph's board
nodes are declared a projection, and the chain a board has no other home for is appended by the seed — a
`platform_version` node type, which `BootstrapPlatforms` cannot delete, because it deletes four named
types and not that one. A render *out of* the graph is **not** in reach and is why this is planned rather
than landed: `platform_to_registry_json` carries a fixed prop set, the capability trees ride
`seeder_input` raw, and `image` is resolved to an absolute path on the way in — so the graph does not
hold a board in a form that could be written back as its YAML.

**Catalogue rows — the catalogue is code, and there is nothing to project.**

`component_rows::Row` (`subsystems/project/component_rows.rs:52`) is a `&'static` table: no file, no
parse, no second copy. The rule this plan exists to enforce is already the rule there — the row is
authority exactly where it speaks (`stated_requirements`), the record states the same three facts because
`spec_from_row` projects them, and `component_provenance::catalogue_disagreements` reports a record that
disagrees field by field. A graph record *of a row* would be a copy with no writer and no reader, and the
rendered copy a component has (`SPIRE.component.yaml`) is already Phases 1–4's subject. This pair closes
with no code.

**`SPIRE.application.json` — the reserved field, landed.**

The component projection opens with `# generated — do not edit`; JSON has no comments, so the marker is a
**reserved field the struct does not declare**. `ApplicationSpec` (`spire-core/src/app_model/application.rs:605`)
carries no `deny_unknown_fields` and `parse_spec` is a plain `serde_json::from_str`, so a top-level key
the reader does not name is ignored by construction — no `spire-core` change, and no field a writer would
have to keep true.

Landed: `idf_projects::render_application_record` writes the record, `APPLICATION_GENERATED` is the
sentence it carries, and both writers call it (`application_scaffold` and
`read_application_and_sync_record`) — the record's canonical form is one function rather than two
`to_string_pretty` calls that could drift apart. It is a wrapper over the spec with `#[serde(flatten)]`
and not a `serde_json::Value`: a `Value` is a `BTreeMap`, which would sort every field of the record
alphabetically, and the order the struct declares is the one a person reads.

The marker is written **only where the record is a projection**: a tree whose record is the only design
statement (scaffolded before `composition.spire` existed) is never rewritten — the sync returns early
without a composition — so such a file never gains a marker it would be lying in. What the tests pin
(`build::idf_projects::tests::a_record_without_the_declaration_is_given_it_once_and_then_left_alone`,
`::the_record_declares_itself_generated_and_reads_back_as_its_design`, and an added assertion in
`::reading_a_design_writes_nothing_and_settling_it_writes_the_record`): a written record parses back to
the same `ApplicationSpec` (equality, not shape), a record without the marker is rewritten once by the
sync and byte-stable on the next read, and a record-only tree keeps a record that never gains it.

**Nothing reads the chain yet.** `composition_history` is an API the store keeps, exactly as
`component_history` is: no door lists, diffs or rolls a design back. The records live in the project's own
store (`<root>/.spire/data`), so the store-level prune that deletes a project takes them with it.

## The risk, said plainly

The file projection is **lossy**: it carries the spec only, not the decisions, history or
embeddings. So it can never be promoted back to a source. That is the point — it is an export, and the
graph keeps everything the export could not.
