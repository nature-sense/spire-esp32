# What a requirement is authority for

Status: **Moves 1 and 2 landed** — the check and the one correction that settles it, and the scaffold
that applies a record where the catalogue is silent. Move 3 is deliberately not planned.
Recorded in `PROVENANCE.md` under *Phase 17 — a requirement is the catalogue's where it speaks, and the
record's where it does not* (Move 1) and *Phase 18 — the scaffold applies the record where the catalogue
is silent* (Move 2).

This continues `docs/component-requirements-rationalisation-plan.md`. Phase 16 wrote a requirement
once, on the component, in three places that are one fact: the code table (`Row` / `Requirements`),
the graph's `ComponentSpec`, and the rendered `SPIRE.component.yaml`. It did not say which of the
three **the build reads**. It reads the table — `required_sdkconfig`, `host_seam` and
`unit_test_manifest` call `component_rows::requirements_for(id)` — so the graph's copy was a record
with no reader but a person, and nothing compared it to the row. Two records could disagree about
the build and neither would say so.

## The decision

The three fields split the spec in two, and the line is *who applies them*:

| Field | Authority | Why |
|---|---|---|
| `kconfig`, `seam`, `host_test_requires` | the **catalogue** (`Row.requirements`) | the scaffold writes them into `sdkconfig`, the include path and both ends of the seam; a record that states them differently describes a build nobody gets |
| `description`, `provides`, `invariants`, `roles`, `device`, `facts`, `source` | the **graph** | a row *seeds* some of them at mint time (`spec_from_row`) and constrains none of them afterwards |
| the rendered copy | neither — a projection | `component_persist::write_component_spec_file` writes the graph, `record_disagreements` reports where it has drifted |

`component_provenance`'s rule 4 — *two records that each state a contract, and disagree, are refused
rather than settled* — does **not** apply to the first row of that table, and that is the whole
decision. A row is not an author's opinion; it is the build's own behaviour. So the disagreement is
computable rather than a judgement, and a repair may settle it without a person — which it must,
because `corrected_problems` re-checks every correction and a finding no correction can clear would
make every repair on that component refuse forever.

## Move 1 — the check, and the correction that settles it *(landed)*

Four small pieces, in the order the dependency runs:

- **`component_rows::state_requirements_on(&mut spec)`** — the one projection *into* a record, beside
  the one projection *out* of a row (`spec_from_row`). Both find the row by the component's own name,
  and a test asserts they state one thing for every row, so a repair cannot correct a record into a
  structure the projection beside it would never produce. A component the table does not describe is left
  exactly as it is.
- **`component_provenance::catalogue_disagreements(spec)`** — every way the three fields differ from
  the row, as sentences in `field_disagreements`' structure, naming both sides. Pure: one table lookup,
  no read of the tree. Empty for a component the table does not describe, which is also why a
  library's own components never reach it.
- **composed into `provenance_problems`**, so the row's mark, `idf_component_audit`, the repair's
  `problems` and the shipped-spec test all report it — one answer, in one list, in the same words.
- **`RepairKind::Requirements`**, tried **first**, with every other correction built on
  `intended = spec + the row's requirements`: a document, an adopted record or a re-rendered copy that
  kept a stale requirement would be refused by `corrected_problems` for a field it was not correcting.
  It is held to the guard every write that renders the copy is held to (`copy_states_nothing_new`): a
  copy stating something the graph does not hold is never rendered over, so that case falls through to
  the adopt, which takes the copy's words *and* re-states the requirement on them.

`component_persist::implied_component_spec` also mints with the row's three fields, because a spec this
tool invents should not disagree with the build on the day it is written. A copy that *is* there is
left exactly as its author wrote it — a stale one is reported and repaired, not silently rewritten by
a read.

What it costs: a record seeded before Phase 16, or hand-edited, now reports up to three findings, and
one repair per component settles them. In the shipped library only `ble` states a requirement
(`CONFIG_BT_ENABLED=y`, `CONFIG_BT_NIMBLE_ENABLED=y`, its seven-name seam, `flatbuffers/include`), so
the class fires once — and every other component's three fields are empty on both sides, which is why
no rendered copy changed.

## What Move 1 does not buy, said plainly

**The graph still does not drive the scaffold.** `idf_projects` holds no `ComponentSpec` and no store
handle: it reads the table, and the record is now checked against it rather than read by it.

**And a component the catalogue does not describe requires nothing, whatever its record says.**
`requirements_for` answers `EMPTY_REQUIREMENTS` for a name the table does not hold, and all three
scaffold sites read that answer. A library's own component that needs a `CONFIG_*` line, a seam, or a
host-test include root states it in its spec — and the scaffold drops it, silently, in every build
made from that library. That is not a gap Move 1 closes; it is the reason to keep going, and the
record is now the place the fact is written down. Move 2, below, is what closed it.

## Move 2 — the fallback that makes a record count *(landed)*

One rule: **the row where it describes the component, the record otherwise.**

Not "the record always". A record of a component the catalogue describes may predate the row — Move 1
says so, and its repair is the fix — and letting it win would silently drop `ble`'s `CONFIG_BT_*` from
every build made from such a library. The row is authority exactly where the catalogue speaks; the
record is authority where it is the only speaker. That is also what keeps Move 2 from being a rewrite:
for every component the table holds, the resolved requirement is the row, so all twenty-one shipped
components resolve to what they resolve to today and no rendered tree moves.

The structure is a resolver threaded through, not a store handle inside the scaffold:

| Site | Before | After |
|---|---|---|
| `required_sdkconfig` (`idf_projects.rs`) | `requirements_for(component).kconfig` | `stated_requirements(component, components).kconfig` |
| `host_seam` | `requirements_for(held).seam` | the same resolver, returning an owned `ComponentSeam` |
| `unit_test_manifest` | `requirements_for(used).host_test_requires` | the same resolver |
| `application_scaffold_with_answers` | did not exist | one `ScaffoldAnswers { board, components }` |

`component_rows::stated_requirements` is the rule in one function: `row_for(component)` first, the
record `components` holds otherwise, `Default` (nothing) when neither speaks. It returns an **owned**
`StatedRequirements`, because half of the answer is a row's `&'static str` and half is a record's
`String`, and the phase that writes a build file needs both in one form. `application_scaffold` and
`application_scaffold_with_board` keep their signatures and hand `ScaffoldAnswers::default()`'s
components — the catalogue alone — so every existing caller and every golden renders byte for byte, and
the new capability is one function a caller has to ask for on purpose.

The specs come from the **caller**, never from a read inside the scaffold. `ScaffoldBuildConfig`
(`build/mod.rs`) is the message both ESP-IDF scaffold paths already travel on, so it gained
`components: Vec<ComponentSpec>`. The **callers** resolve it — the two `project_creation` sites
(`scaffold_spec_in_memory` and the streaming create/plan handler), through one helper there
(`library_component_specs`) that knows the three things deciding which records they are: the library's
root, the structure (an application, or nothing to read), and the graph handle. The router
(`subsystems/build/build_manager.rs`) forwards the field untouched; it is the one place that could not
resolve it, because a relative library path means nothing without the project root it is relative to.
`component_persist::stated_component_specs_with_unreadable` is the read itself: `components_of(root)` in
order, one `load_component_spec` each, a component with no record **absent** rather than empty — and, beside
the specs, the components it could not answer for (`stated_component_specs` is the same read with the names
dropped, for a reader that only wants the specs).

What it cost, as observed rather than predicted:

- **the message grows** — a library's records ride on every scaffold request. The specs themselves are
  what travel, as the plan said: a projected `Vec<(String, Requirements)>` cannot hold a record's seam,
  whose seven names are owned strings;
- **the library root travels with them** — `stated_component_specs` names the store namespace with
  `edit_history::library_name(root)`, and the root is the caller's `embedded_root`/library path, which is
  the same directory the scaffold writes the application beside;
- **the fail-open path is now said, not just logged.** `stated_component_specs` still answers the specs
  alone when the store cannot be read — a build must not fail because a second speaker had nothing to
  say — but the read's *failures* are a second value
  (`stated_component_specs_with_unreadable`), and the helper turns a non-empty set into
  `ScaffoldSpec.records_warning`, drawn by the wizard beside `design_warning` and handed back by the
  bridge. The distinction it encodes is the whole point: a library with no records, an application with
  no library, and a flow with no graph handle are ordinary absences and stay **silent**; a store that
  could not answer for a component is the one case in which a requirement a person wrote is missing
  from their build, and it is named — component by component;
- **one public check kept its old signature on purpose** — `spawn_argument_gaps` compares a written
  `spawn` against `expected_spawn_args`, and the seam's argument is caught by the constructor's own
  arity rather than by the expected list: a call that drops the host and a call that invents one both
  fail `constructor_arities`, with or without a record stating the seam. So the check resolves the
  catalogue alone, and nothing had to hand it records it does not read;
- **the goldens were the gate, and they held** — every test that renders an application renders byte for
  byte; the one case that changes is a component the table does not describe, covered per site by
  `a_component_the_catalogue_does_not_describe_states_its_requirements_in_the_build`.

Move 2 landed **after** Move 1, and that order was not negotiable: a scaffold reading records with no
check on them is how a stale `ble` record silently drops the Bluetooth stack from a build that
compiled before.

## Move 3 — the record as authority *(not planned)*

Once every record states what the catalogue states and drift is reported, the row could become a
*seed* — what `spec_from_row` is already for — and the scaffold could read the graph for the three
fields, falling back to the row. Not in this plan, for three reasons: it inverts the dependency for
every project, including ones whose store is behind the binary (a store written by an older build
states less, and "less" would become a build that configures nothing); it makes a bad record able to
break a build rather than merely be reported; and it puts the store read *inside* the scaffold, which
is the one thing that lets the plan phase run without a tree. The catalogue is code because a
component's requirement is a fact about the framework, not about a project — Move 2 says a project may
add what the framework does not describe, and that is enough.

## Tests

Move 1, landed — each with the failure it exists to catch:

| Test | What it pins |
|---|---|
| `every_row_states_its_requirements_on_a_bare_spec` | `spec_from_row` and `state_requirements_on` state one thing for every row — and every row's name round-trips through `row_for` |
| `a_component_the_table_does_not_describe_keeps_the_requirements_it_has` | the projection into a record writes nothing it was not told |
| `a_record_that_states_the_catalogues_requirements_disagrees_about_nothing` | the check accepts the state every row-seeded spec is in, asserted *through* the projection so the two cannot drift apart |
| `a_record_that_states_other_requirements_is_reported_field_by_field` | three sentences, each naming both sides, the row's side first |
| `the_check_reports_the_requirement_beside_the_tree_and_the_corpus` | the composition: `provenance_problems` reports it, so the audit, the row's mark and the shipped-spec test do too |
| `a_component_the_catalogue_does_not_describe_disagrees_about_nothing` | the catalogue's silence is not an answer |
| `a_repair_takes_the_requirement_from_the_catalogue_the_build_applies` (integration) | the whole door: the audit reports three, the repair answers `requirements`, the store and the rendered copy both carry the row's lines, and a second audit is clean |
| `a_repair_that_adopts_the_trees_copy_still_states_the_catalogues_requirement` (integration) | the guard and the invariant together: a copy that states more is adopted rather than rendered over, and the write that adopts it still states the row's lines — the author's invariant and the catalogue's `kconfig` in one record |

Move 2, landed — each with the failure it exists to catch:

| Test | What it pins |
|---|---|
| `the_catalogue_answers_where_it_describes_the_component_and_the_record_where_it_does_not` | the rule itself, both halves on one call: a record of `probe` is what the build is written from, and a *stale* record of `ble` loses to the row on all three fields, under any spelling of the id |
| `a_component_the_catalogue_does_not_describe_states_its_requirements_in_the_build` | the three sites at once, through the real scaffold: the record's `CONFIG_*` line in `sdkconfig.defaults`, its seam in the unit's header and in `main/`, its include root on the unit test's path — and the same design handed over with no records emits none of the three |
| `the_scaffolds_records_are_this_librarys_stated_specs_and_nothing_else` (integration) | the read behind them, through a real graph: the tree's order, a directory with no record contributing nothing, the catalogue still answering for the component it describes, and another library with the same directory reading nothing |
| `every_requirement_the_catalogue_states_is_a_path_this_tree_has` | the requirement's *truth* where a read reaches it: `ble`'s seam resolves in `include/` and `test/`, the three headers declare `Host`, `NimbleHost` and `FakeHost`, `flatbuffers/include` is a directory under `components/`, and each `CONFIG_*` line has the structure `sdkconfig` reads |
| `a_scaffold_without_the_three_facts_reads_records_from_nowhere` | the gate's three refusals and their **silence**: no library root, a structure that is not an application, and no graph handle each answer with no records *and no warning*, because an ordinary absence is not a report |
| `the_scaffolds_gate_hands_over_this_librarys_records_and_says_nothing_when_it_read_them` (integration) | the gate with all three facts real, through a real graph: the records the read returns, the probe's `CONFIG_*` and include root through `stated_requirements`, the catalogue still answering for `veml7700`, `None` because nothing failed — and a root with no components answering empty and quiet |

## Risks and what to watch

- **A repair is one correction per call.** A record that is both stale about its requirement and
  missing its document needs two sweeps. That is the existing contract (`RepairKind` names one), and
  the requirement is tried first so the second call is not refused for it.
- **The seam is compared whole.** `ComponentSeam`'s `Display` writes all seven labelled names, so the
  sentence is the two declarations rather than a field-by-field diff — the same choice Phase 16 made in
  `field_disagreements`.
- **`intended` is what every branch writes.** A corrected record therefore cannot re-introduce a stale
  requirement; the branch that *reports* the requirement is branch 0 alone. And branch 0 is held to
  `copy_states_nothing_new` like every other branch that renders the copy, so a repair never trades away
  a word the author wrote in order to state the catalogue's — the adopt states both.
- **What is still unchecked, and what is no longer.** A row's *paths* are now checked against the tree it
  names (`every_requirement_the_catalogue_states_is_a_path_this_tree_has`): the seam resolves in both
  `include/` and `test/`, each of the three headers declares the class the seam names, and each
  `host_test_requires` root is a directory under `components/`. What stays a compile's is a `CONFIG_*`
  symbol — whether `CONFIG_BT_NIMBLE_ENABLED=y` switches a stack on is not a fact this repository holds —
  and agreement *below* a name: a header can still declare `ble::Host` and no longer mean what a unit
  holds it for.
