# Rationalising component requirements

Status: **Landed — Phases A, B1 and B2**, and recorded in `PROVENANCE.md` under *Phase 16 — a
requirement is stated on the component, once*. Its successor — what that record is *authority* for, the
check that it states what the build applies, and the repair that settles it — is
`docs/graph-authoritative-scaffold-plan.md` (Phase 17), whose Move 1 landed next, and whose Move 2 landed
after it (Phase 18): the scaffold now reads a component's **record** where the catalogue does not describe
it. This plan's Move 1: the
three inline `sdkconfig` appends in `application_scaffold_with_board` are now one
`sdkconfig_block(application)` beside `requires_block`/`framework_block`/`library_block`, so every build
file is a template plus a block function rather than a template plus appends. Move 2's Phase A landed
next: the three component-requirement sites read one `requirements_for(id)` table in
`subsystems/project/component_rows.rs`, and `idf_projects.rs` no longer names a component. B1 gave a
component spec the structure to *state* its requirements, in the graph and in the YAML, with no output
change. B2 put the requirement on `Row` itself and re-rendered `ble`'s copy, so the requirement is now
written on the component in three places that are one fact: the code table, the graph, and the file a
person opens.

## The problem

The scaffold already has the right structure — *one fact, one renderer, read by many*. What is left is a
thin layer of **component-specific knowledge written as code**, in three places, in three spellings.
It is not wrong; it is the one part of the generator that would have to be edited to add a second
component that reaches the same hardware.

## Before Phase A: three sites, three spellings

The line numbers are the ones the plan was written against; the names are what the code used before
Phase A landed.

| Requirement | The site (before) | What it hardcoded |
|---|---|---|
| `sdkconfig` lines | `required_radio_sdkconfig` (`idf_projects.rs:519`) via `provides_bluetooth` (`:542`) | `CONFIG_BT_ENABLED=y`, `CONFIG_BT_NIMBLE_ENABLED=y` |
| the host seam | `bluetooth_host_seam` (`:4487`) → `BleHostSeam` (`:4509`) | `ble::Host`, `ble::NimbleHost`, `ble::test::FakeHost`, `ble_host.hpp`, `ble_nimble.hpp` |
| host-test include | `unit_test_manifest`'s `uses.iter().any(\|used\| used == "ble")` (`:6251`) | `flatbuffers/include` |

Two neighbouring things are **not** this problem, and should not be swept into it:

- **`C_LIBRARY_NAMES` (`:2521`)** is a property of an *identifier* (`clock`, `time`, `malloc` collide
  with the C global scope), not of any component. It stays a table, beside `unit_namespace` — which is
  the half that applies it: a name in the list gains `_unit` as its namespace. Moving the table next to
  `ident_of` would separate a rule from its only reader, so it stays where it is.
- **The `type:` rule** for a wrapped library is already generic (`unit_unnameable_components`, `:4533`)
  and irreducible: a directory name cannot tell you the class a header declares, so the design has to
  say it. Nothing to move.

So the target is three fields, on one component.

## The model

One struct per component, holding the three facts together:

```rust
/// What a component's *presence* requires of the build — the lines the silicon needs, the seam a
/// unit is handed, and the extra roots a host test must reach.
#[derive(Clone, Copy)]
pub struct Requirements {
    /// `sdkconfig` lines the component's presence requires, written verbatim.
    pub kconfig: &'static [&'static str],
    /// The abstract seam a unit reaching this component is handed, when it has one.
    pub seam: Option<&'static HostSeam>,
    /// Extra include / `REQUIRES` roots a host test needs, as library-relative paths.
    pub host_test_requires: &'static [&'static str],
}

/// The names one host seam takes — the abstract type, the real implementation and the fake, written
/// once so the header, `main/` and the unit's test cannot spell them differently.
#[derive(Clone, Copy)]
pub struct HostSeam {
    pub include: &'static str,
    pub type_name: &'static str,
    pub param: &'static str,
    pub member: &'static str,
    pub fake_type: &'static str,
    pub real_include: &'static str,
    pub real_type: &'static str,
}
```

`BleHostSeam` (`:4509`) is already exactly `HostSeam` — it was never Bluetooth-specific in structure, only
in name. Rename it; the seven fields do not change.

`ble`'s entry becomes data:

```rust
const BLE: Requirements = Requirements {
    kconfig: &["CONFIG_BT_ENABLED=y", "CONFIG_BT_NIMBLE_ENABLED=y"],
    seam: Some(&HostSeam {
        include: "ble_host.hpp",
        type_name: "ble::Host",
        param: "host",
        member: "host_",
        fake_type: "ble::test::FakeHost",
        real_include: "ble_nimble.hpp",
        real_type: "ble::NimbleHost",
    }),
    host_test_requires: &["flatbuffers"],
};
```

## The YAML it renders

Because `ComponentSpec` derives `Serialize`/`Deserialize` and `render_yaml`/`parse_yaml`
(`component_spec.rs:693`, `:704`) are thin serde wrappers, adding the fields to `ComponentSpec` makes
them visible in, and readable from, `SPIRE.component.yaml` with no separate parser:

```yaml
# components/ble/SPIRE.component.yaml
name: ble
kind: library
description: A BLE GATT peripheral: …
provides:
  - radio.bluetooth
kconfig:
  - CONFIG_BT_ENABLED=y
  - CONFIG_BT_NIMBLE_ENABLED=y
seam:
  include: ble_host.hpp
  type_name: ble::Host
  param: host
  member: host_
  fake_type: ble::test::FakeHost
  real_include: ble_nimble.hpp
  real_type: ble::NimbleHost
host_test_requires:
  - flatbuffers
invariants:
  - it owns no radio, no pins and no board facts …
```

Every field is `#[serde(default, skip_serializing_if = …)]`, so a component with no requirements
renders exactly as it does today and an existing `SPIRE.component.yaml` parses unchanged.

## What the three sites became (Phase A)

1. **`required_radio_sdkconfig` → `required_sdkconfig`.**
   Before: `application.units.any(|unit| provides_bluetooth(&unit.id))` → two hardcoded lines.
   Now: a union of `requirements_for(&unit.id).kconfig` over the units, in unit order, de-duplicated. A
   second component with `kconfig` lines is picked up with no change here.

2. **`bluetooth_host_seam` → `host_seam`.**
   Before: `held_candidates(…).any(provides_bluetooth)` → one hardcoded `BleHostSeam`.
   Now: the first held candidate whose `requirements_for(id).seam` is `Some` — that `HostSeam` is
   returned. The `BleHostSeam` struct, the literal and the `provides_bluetooth` call all went.

3. **`unit_test_manifest`'s `== "ble"`.** Before: `if uses.iter().any(|used| used == "ble") { headers
   += flatbuffers/include }`. Now: for each `used`, add every `requirements_for(used).host_test_requires`
   root — the literal, the comparison and the comment that explained it are a loop over data.

`provides_bluetooth` is gone: its one job — "is this component `ble`?" — is now `requirements_for(id)`,
and each reader asks for the field it actually needs (`kconfig`, `seam`, `host_test_requires`) instead
of the three of them re-deriving the same predicate three ways.

## Delivery in two phases

**Phase A — the companion table (landed).**
`Requirements` and `HostSeam` live beside `Row` in `component_rows.rs`, with `requirements_for(id)` next
to `row_for`: one `match` on the normalised identifier, `&EMPTY_REQUIREMENTS` as the default. The three
sites read it. Nothing in `Row`, `ComponentSpec` or `SPIRE.component.yaml` moved, so the blast radius is
the three functions and their tests — and the output is byte-identical (the whole `--lib` suite passes
with the same generated files).

What it removed:

- `required_radio_sdkconfig` → `required_sdkconfig`: a union over the units, de-duplicated, in unit order;
- `bluetooth_host_seam` + `BleHostSeam` → `host_seam`, returning the catalogue's `HostSeam`;
- `unit_test_manifest`'s `used == "ble"` → a loop over `host_test_requires`;
- `provides_bluetooth`, whose last caller was the unnameable-components filter (now
  `requirements_for(id).seam.is_none()`).

**Phase B — fold it onto the component (a plan, in two steps).**

The end state is one statement per requirement, on the component it belongs to, and a rendered
`SPIRE.component.yaml` that says it too. Two things make that less than mechanical, and they are the
reason this is written down before `Row`, `ComponentSpec` or any YAML moves.

### B1 — the spec learns to state a requirement, and every reader learns to see it (landed)

Landed on its own, as designed: nothing produces these fields yet, so the step added a structure and
changed no output — the suite went from 731 to 740 with no rendered copy touched, which is what makes
it reviewable without reading a single YAML diff.

- **An owned seam.** `HostSeam` in the catalogue spells its seven names `&'static str` because it is a
  `const` table. A spec is read back from a file, so it cannot: `ComponentSeam` in `component_spec.rs`
  borrows the structure and owns the strings. One type cannot be both, and the direction that matters is
  catalogue → spec (`HostSeam::to_spec`), because nothing ever writes a spec's names back into the
  table.
- **Three fields on `ComponentSpec`** — `kconfig`, `host_test_requires`, `seam` — each
  `#[serde(default, skip_serializing_if = …)]`, so every copy that states none renders exactly as it
  does today. `new()` leaves them empty. `serde` gives one property for free: a `seam:` block missing
  one of the seven names *fails to parse* rather than arriving half-stated.
- **Three anchor properties in the graph.** These are facts about the component itself, not
  relationships to anything else, so they ride on the anchor the way `invariants` already does — a
  `seam` node plus seven edges would be eight nodes to render one constructor argument. `seam` is
  stored as one JSON object serialised by `serde`, so the key spelling inside it is the same one the
  file uses, and `reconstruct` refuses a block it cannot read back rather than defaulting it.
- **No schema version.** `prop_list` on a property a stored graph does not carry is empty, and an
  absent `seam` is `None` — a spec stored before B1 reads back exactly as it was written, which is the
  graph-side twin of `#[serde(default)]`.
- **Two refusals in `validate`.** A `kconfig` line that is not `CONFIG_…=…` would read as a stated
  requirement and do nothing (a malformed line is silently ignored), and a **driver** may not state a
  seam — the driver taxonomy already says its one dependency is its bus handle, so a second route in
  would be a contract that lies. Both are the class of lie `validate` exists for.
- **The copy-versus-record comparison.** `component_provenance::field_disagreements` (and
  `states_everything`, which decides whether one record may adopt another) gain the three fields. Not
  `component_persist`: the comparison that matters is the one this module makes.

`has_contract` does **not** gain them: a requirement is not a word anyone wrote *about* the component,
it is what the build must be told, so a component whose only content is `kconfig` is still a stub.

### B2 — the catalogue states it, and the projection writes it (landed)

- `Row` gained `requirements: &'static Requirements`: one line on each of the table's twenty-one rows,
  `&EMPTY_REQUIREMENTS` on all but `ble`, which carries `&BLE_REQUIREMENTS`. `requirements_for`
  collapsed to `row_for(id).map(|row| row.requirements).unwrap_or(&EMPTY_REQUIREMENTS)` — the `match`
  on the identifier went, and with it the last place the table and its requirements could disagree
  about which components exist.
- `spec_from_row` projects the three fields, so a spec built from a row states what the row states.
- `idf/components/ble/SPIRE.component.yaml` gained its three blocks — the only rendered copy that
  changed, because the other twenty skip empty fields. Checked byte for byte against
  `render_yaml(spec_from_row(row))`, so the file is exactly the projection rather than a hand-edit that
  parses to the same thing.
- The acceptance was written in B2 rather than existing beforehand: `the_copy_beside_ble_states_what_its_row_states`
  (`component_rows`) puts the copy and the row side by side, field by field and as text. `component_status`
  was the wrong home for it — it reads a *library's* components against the graph, not against the
  catalogue, and `ble` has no graph record in the vendored library.

### What B does not buy, and why it is still worth doing

`idf_projects` holds no `ComponentSpec` and no store handle — it reads the catalogue — so after B2 the
YAML is a **record** of the requirement, not the thing the scaffold reads. Making the graph
authoritative at scaffold time would mean threading the project's component specs into the scaffold;
that is a third move, out of scope here, and worth saying plainly so nobody reads B2's YAML as its
input.

What B does buy is the property the goal named: the requirement is stated once, on the component it
belongs to, in the code table and in the file a person opens — rather than in a `match` beside the
table that has to be kept in step with it.

## Tests

Existing tests stay green because the *output* is unchanged — that is the acceptance test for Phase A:

- `a_composition_using_ble_enables_bluetooth_in_the_sdkconfig_defaults` (`:18047`)
- `an_application_writes_its_chip_into_the_sdkconfig_defaults` (`:17967`)
- `a_unit_wrapping_ble_puts_the_vendored_flatbuffers_include_on_its_host_test_path` (`:13480`)
- the `hub` seam tests

New tests for Phase A (landed):

- `ble_states_the_stack_the_host_and_the_include_its_host_test_needs` (`component_rows`) — the two
  `CONFIG_BT_*` lines, all seven seam names and `flatbuffers/include`, checked against one entry;
- `a_requirement_is_found_by_the_component_identifier_and_by_nothing_else` (`component_rows`) —
  `Ble` → `ble`, `ble_publisher` → nothing, and a described row with no requirements → empty;
- `a_requirement_is_stated_once_per_component_not_once_per_unit` (`idf_projects`) — `ble`, `BLE` and
  `ble_publisher` in one composition yield the two lines exactly once.

One Phase A test the plan wanted is **not** written, because the structure it describes does not exist yet:
"a component with `kconfig` but no `seam` emits its lines and no constructor argument". No row states
`kconfig` alone, and inventing one to test the union would test a component this tree does not ship.
The union is tested directly, and the empty case is covered by the `sen66` assertion; the test arrives
with the first kconfig-only component, or with Phase B's fixtures.

New tests for Phase B:

B1 (the structure) — **landed**:

- `a_spec_that_states_a_requirement_survives_its_graph` (`component_spec`) — a seam, two `kconfig` lines
  and a host-test root survive `decompose`/`reconstruct` *and* `render_yaml`/`parse_yaml`, so the graph
  and the file hold the same three facts;
- `a_seam_missing_one_of_its_names_is_refused` (`component_spec`) — a `seam:` block with six of the seven
  fails to parse, rather than arriving as a constructor argument with no parameter name;
- `a_copy_written_before_requirements_still_parses_and_renders_as_before` (`component_spec`) — the shipped
  `components/sht20/SPIRE.component.yaml` reads back as a spec with no requirements and renders to the
  same text, which is the `skip_serializing_if` promise checked against a real file;
- `a_kconfig_line_that_is_not_a_config_line_is_refused`, `a_driver_states_no_seam`,
  `a_blank_seam_name_is_refused` (`component_spec`) — the `validate` refusals;
- `two_records_that_differ_about_a_requirement_are_reported` and
  `a_copy_that_names_another_host_is_reported_against_the_record` (`component_provenance`) — the
  copy-versus-record sentence, and which side may adopt the other;
- `a_seams_names_cross_into_a_spec_unchanged` (`component_rows`) — the seven names, one string, because
  the failure it guards is a transposition.

B2 (the projection) — **landed**:

- `a_row_spec_carries_what_its_row_requires` (`component_rows`) — `spec_from_row(ble)`'s three fields are
  `requirements_for("ble")`'s, so the projection cannot state a second opinion; and `sht20`'s are empty,
  which is what keeps every other copy rendering as before;
- `the_copy_beside_ble_states_what_its_row_states` (`component_rows`) — the acceptance: the shipped
  `components/ble/SPIRE.component.yaml` parses to `spec_from_row(row_for("ble"))` and re-renders to the
  same bytes.

## Risks and what to watch

- **The copy-vs-spec check.** The comparison lives in
  `component_provenance::field_disagreements` (`:411`), not `component_persist` — `component_persist`
  believes the copy on name and kind alone (`implied_component_spec`). Both functions, and
  `states_everything` beside them, see the new fields, or a copy whose seam changed would be reported as
  agreeing when it does not.
- **Name normalisation.** `requirements_for` answers through `row_for`, which normalises through
  `ident_of` for the same reason `provides_bluetooth` did (`ble_publisher` answers nothing), and a test
  pins it.
- **Ordering.** `required_sdkconfig` must keep the target-then-design-then-radio order that
  `sdkconfig_block` and its tests pin; unioning components must not reorder lines a design stated.
- **One seam today, not one seam ever.** `HostSeam` is `Option`, and `host_seam` returns the *first*
  held component's seam. If a unit ever holds two seam-bearing components, that rule has to be stated
  (first wins, or refuse) — today it cannot arise, and the doc should say so rather than pretend.
- **A copy that was written before B2.** No migration is needed: the three fields are `serde(default)`,
  so the twenty copies that state no requirement still parse and re-render exactly as they were written
  — `a_copy_written_before_requirements_still_parses_and_renders_as_before` holds `sht20` as the witness.

## Rollout order

1. ~~Phase A: `Requirements`/`HostSeam`/`requirements_for`, the three sites rewired, tests green.~~
   Landed.
2. ~~`C_LIBRARY_NAMES` moved beside `ident_of`.~~ **Dropped, and the plan was wrong about it.** The
   const sits beside `unit_namespace`, its only non-test reader, and the two are one rule — a name in
   the list gains `_unit` as its namespace. `ident_of` is 6,700 lines away and does not read it;
   moving the table there would separate a rule from the half that applies it. What the code does
   need is the reason stated where the table is, and it already is.
3. ~~Phase B1: the spec learns to state a requirement — `ComponentSeam`, three fields, three anchor
   properties, two `validate` refusals, the provenance comparison.~~ Landed; 740 tests, no output
   change.
4. ~~Phase B2: `Row.requirements`, `spec_from_row`, and `ble`'s rendered copy.~~ Landed; 742 library
   tests (959 across the workspace's 30 test binaries), one rendered copy changed (`ble`).
5. ~~Delete `provides_bluetooth` once nothing but `requirements_for` calls it.~~ Landed — it had one
   caller left (the unnameable-components filter) and that now asks the seam for itself.
6. **Moves 2 and 3 of `docs/graph-authoritative-scaffold-plan.md`.** Move 1 there — the check that a
   record states what the catalogue states, and the repair that settles it — is landed (Phase 17 in
   `PROVENANCE.md`). Move 2, threading the project's component specs into the scaffold so a component the
   catalogue does not describe can state a requirement that is *applied*, is landed too (Phase 18):
   `component_rows::stated_requirements(component, &specs)` answers the row where the table describes the
   component and the record where it does not, `ScaffoldBuildConfig` carries the library's records, and the
   caller that holds the graph resolves them through one helper (`library_component_specs`) whose three
   refusals are tested and whose one *failure* — a record the store could not read — is carried to the
   wizard as `ScaffoldSpec.records_warning` rather than only logged. Move 3 — making the record authority
   over the row — is still not planned, for the three reasons that document gives.

