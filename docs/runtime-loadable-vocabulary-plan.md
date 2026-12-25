# A capability name is a line in a file, not a rebuild

> **Superseded in part (Phase 6).** The overlay this plan landed on disk — `capabilities.yaml` in the
> app's config directory — is gone. Its additions now live on a `capability_vocabulary` node in the
> shared knowledge store, written with the `capabilities/add` tool and read at startup and on
> `platforms/reload`; there is no file to open. The rule set, the merge and the refusals are
> unchanged, and so is the embedded floor (`spire-core/src/app_model/capabilities.yaml`,
> `include_str!`). Everything below about *the file* describes Phase 21 as it landed; see
> `docs/platform-graph-source-of-truth.md` Phase 6 for where it ended up.

Status: **Landed — Phase 21.** Written against `7db5aa4` in this repo and `97386ad` in `spire-core`; landed
as this repo's commit beside `spire-core`'s `594fe85`. Line numbers are the ones the plan was written
against — this repo's unless a path says otherwise — so `PROVENANCE.md`'s Phase 21 section carries the ones
the code now has. The gates below are the plan's expectations; what they actually said is recorded there,
which is why two of the numbers differ (the `spire-esp32` unit test split into two, both pure, so the lib
gained two rather than one).

This is the deferred half of two notes that were written as promises rather than plans.
`docs/in-app-board-authoring.md` §"The one architectural decision" calls it *"the fork in the road"*, and
`docs/in-app-application-authoring.md`'s MVP/later list names the same fork: *"a runtime-loaded capability
vocabulary, so a board that needs a new capability name stops being a Rust recompile."* Phase 20 closed a
wall a **refill** hit. This closes the one a **person** hits with a board that is correct.

## The problem

The vocabulary is one parsed tree and four decisions read from it, and three of the four are refusals:

| Where | What it decides | Who reads it |
| --- | --- | --- |
| `capability_vocabulary.rs:535` `is_known_path` | whether a `role:`/`roles:`/`provides:` names a thing that exists — at **any** depth | `component_spec.rs:395`, `spire-core`'s `application.rs:1813` and `:2743` |
| `:65` `unknown_names` | whether a board's `capabilities:`/`realized:` names exist under a category it has | the board validator, `seeder_input` (`:1027`) |
| `:643` `malformed_capabilities` | whether a *stated* property matches the structure | the same two doors |
| `:548` `categorized_paths`, `:565` `capability_catalog` | what a picker offers and what a prompt is allowed to suggest | `platform_tools.rs:260` and `:735`, `coordinator.rs:5389`, `SpireBridge.swift:1460` |

So the wall is one file, and it is met by the ordinary case. `sensing` holds `imu`, `temperature`,
`humidity`, `magnetometer`, `light`, `proximity`, `particulate`, `co2`, `voc`, `nox` — and nothing else. A
person who owns a BMP280 and authors the board **in the app**, which is the whole point of the two authoring
notes, writes `roles: [sensing.pressure]` and is refused. The remedy the refusal offers
(`component_spec.rs:399`) is *"add it to `schema/capabilities.yaml`"* — **a path that no longer exists**: the
file moved to `spire-core/src/app_model/capabilities.yaml` when the vocabulary was consolidated (ADR 0001,
`spire-core/docs/adr/0001-app-model-home.md:92`–`95`). So the sentence a person is handed names a file that
is neither where it says nor theirs to edit, and following it means two checkouts, a rebuild and a release.

The bill is not only the wall. `vocabulary()` (`:24`) parses the whole YAML document on **every** call — it
is called from `:34`, `:536`, `:551`, `:566` and `:647` — and `is_known_path` then walks the entire tree for
one answer, so `unknown_device_roles` (`:613`) parses once per declared role. That is affordable today and
would not be once the file is on a disk: a runtime file without a cache is either slow or a second copy, so
the cache is part of this phase rather than an optimisation beside it.

## What is already true, and why it bounds the change

- **The rule the phase needs already exists** — in the file itself: *"Open on vocabulary. A new name under a
  category is legal … adding a capability is appending a line here, never a change to the loader"*
  (`capabilities.yaml:11`–`13`). This phase does not invent permission to add a name; it moves *who may
  append*, from someone with the repository to the person who owns the board.
- **The runtime-loading pattern already exists** for the catalogue beside it: `Platform::stores()`
  (`platform.rs:513`) resolves `boards/`, `platforms/` and `chips/` under the application's config dir, each
  with its own `$SPIRE_*_DIR` override for tests, CI and containers (`:460`, `:469`–`482`), deduplicated by id
  (`:536`). And it states the property this phase must keep: *"There is no second copy to keep in sync, which
  is what removes the drift a cache reintroduces"* (`:488`).
- **The envelope does not have to change.** `capabilities/vocabulary` (`coordinator.rs:5389`) answers from
  `vocabulary_reply` (`platform_tools.rs:260`–`269`), the refusal echo is the same reply (`:250`), and the
  capture prompt's catalogue is built from `capability_catalog` (`:751`). All four read *the tree the
  validators use*, so a name added at runtime appears in the picker, in the prompt and in the validator at
  once — no wire change, and therefore no Swift change.
- **Both seams exist.** Startup has `parallel_init` (`startup_phases.rs:2712`–`2714`), whose
  `PlatformBootstrapPhase` (`:614`) already re-seeds from the stores through one shared implementation
  (`:635`); live reload has `platforms/reload` (`platform_tools.rs:96`, `:457`), which exists precisely so an
  in-app capture does not need a restart.

## The model

Three functions and one rule. The types are the whole design:

```rust
/// The embedded grammar — still the floor, still compiled in, still the copy that travels with the
/// loader that validates against it.
const EMBEDDED: &str = include_str!("capabilities.yaml");

/// `vocabulary` with `additions` layered over it — **pure**, so the rule is testable without a
/// process-global and the refusals are a value rather than a side effect.
pub fn merged(vocabulary: &Value, additions: &Value) -> Result<Value, Vec<String>>;

/// Install the overlay for this process, **all-or-nothing**: `Err` carries the refused paths and
/// leaves the embedded grammar exactly as it was.
pub fn install(additions: &str) -> Result<(), Vec<String>>;

/// The one reader every other function in the module goes through — the tree, parsed once, instead of
/// the document parsed per call.
fn vocabulary() -> Value;
```

The merge rule, one-directional — it can add and it can never subtract:

| The overlay writes | Result |
| --- | --- |
| a **category** the grammar does not have | added, with everything under it |
| a **name** under a category it has | added, with its structure |
| an **`enum[...]`** on a known name that lists options the grammar does not | unioned into the grammar's list |
| a known name whose **property type** differs (`usb: { ports: str }`) | the whole file refused, the path and the property named |
| a known name with a **property the grammar does not have** | the whole file refused, the path and the property named |
| anything at all, to **remove** a name, a property or an option | not expressible: absence is not an instruction |

**Why enums are the one exception.** An `enum[...]` in this file is a list of *names* —
`interface: "enum[mipi-csi, parallel, usb]"` — and a property list is a *structure*. The file's own header draws
that line (`capabilities.yaml:25`–`27`: the shorthand *"fixes the structure; the validator that enforces it is a
separate piece"*), and it is the same line the two rules are named on. A board whose camera is a `dvp`
parallel interface is asking for a **name**; a board whose `ports` is a string is asking to change the
grammar, which is a rebuild and should stay one.

**Why nothing may be subtracted** — this is the module's own reason, inverted. `capability_vocabulary.rs`
`:14`–`15` says the vocabulary is embedded *"so the file and the loader can never be different versions"*. An
additive-only overlay keeps that guarantee while the file is on a disk: the floor ships with the code, so a
file written against an older release can add a name the running binary knows, and can never remove a structure
the running binary validates against. The doc comment is **narrowed, not deleted** — it becomes the statement
of the floor rather than of the ceiling, and the skew it was bought for still cannot happen.

**Why all-or-nothing.** A half-applied grammar is a grammar nobody wrote: a file whose second entry is
refused installs neither entry, so what validates is always either the embedded grammar or the embedded
grammar plus a file that was accepted whole. The alternative — skip the bad line and keep the good ones —
makes "my capability is refused" depend on which *other* line a person got wrong first.

The installed tree is parsed once and kept, so `vocabulary()` clones a tree instead of parsing a document and
`is_known_path` stops paying for a YAML parse per call. Tests install into it through a scoped guard that puts
back what was there on drop — the structure `SeedDirGuard` already uses for `$SPIRE_PLATFORM_DIR`
(`platform.rs:620`–`650`) — so an overlay cannot leak from one test into another's expectations.

**The overlay is written in the same shorthand as the file it layers over** — `str`, `int`, `bool`, a list, an
`enum[...]`, a nested block. It is not a second format: `render_structure` (`:582`) prints an added name's structure
into the capture prompt unchanged, and `validate_leaf` (`:699`) refuses a stated property the structure does not
take, so a capability a person added is checked exactly as strictly as one that shipped. What the merge checks
is *structural agreement* with what the binary already knows; what the shorthand means is not re-decided at
load time, which is what keeps one grammar rather than a grammar and a dialect.

## Move 2 — where the file is, and what a bad one does

**The file is `config_dir()/capabilities.yaml`** (`spire_core::config::config_dir()` — the directory `boards/`,
`chips/` and `platforms/` already live in, `platform.rs:481`, `ffi.rs:2039`), overridable with
`$SPIRE_VOCABULARY_FILE` for tests, CI and containers. A *file* override rather than a store *directory*, which
is where the boards/chips precedent stops applying: the overlay is one grammar layered over another, not a set
of independent entries that could be resolved one by one, so a directory of fragments would need per-file
precedence rules this rule does not have. **Absent is the normal case** and means the embedded grammar, so this
phase writes nothing to a user's disk and every existing install behaves exactly as it does today.

No default copy is seeded into the config dir, and that is a decision rather than a shortcut: a seeded copy is
a second copy of the grammar — the drift `platform.rs:488` names — and it is the copy that conflicts with
every upgrade. An additive file holds only what a person added, so an upgrade can never be at odds with its
contents.

**Two call sites, both seams that already exist:**

- `VocabularyInstallPhase`, first in `parallel_init` (`startup_phases.rs:2712`) so it precedes
  `PlatformBootstrapPhase` (`:2714`) and every phase after it. It needs the graph for nothing, and nothing
  reads the vocabulary *during* startup — every reader is a tool, a prompt section or a validation, all after
  `RegisterToolsPhase` — so being first in the chain is enough, and an ordering claim about the graph would be
  a claim about the wrong thing. One registration covers both binaries, because the CLI drives the same state
  machine (`main.rs:719`);
- `platforms/reload` (`platform_tools.rs:457`) re-reads it beside `seed_platforms`. That is what makes the
  live case true: an agent that captured a board naming a capability it just added does not need a restart,
  and the board-authoring note's *"the board is live when the agent finishes"* stays a sentence about the app
  rather than about the process.

**A file that cannot be read, or does not merge, is loud and harmless.** The phase logs the refused paths at
`warn`, completes, and the embedded grammar stands. The distinction is the one `Platform::load_registry`
already draws between an *absent* store and an unreadable one (`platform.rs:532`–`535`): *"I could not read my
vocabulary"* and *"my vocabulary has no pressure"* must not become the same silence, and a merge that silently
dropped a line would turn a typo back into a silent absence — the failure the whole module exists to prevent
(`capability_vocabulary.rs:7`–`12`).

**The five sentences that send a person to the repository get the file they can actually edit**: the
`component_spec.rs:399` refusal (`schema/capabilities.yaml`, a path ADR 0001 removed), the two `tracing::warn`
messages in `seeder_input` (`capability_vocabulary.rs:1146` and `:1170`), `component_rows.rs:60` and
`examples/backfill_component_specs.rs:16`. A refusal whose remedy no longer exists is worse than a refusal.

## Move 3 — the tests

Six, and the reason there are six rather than one is that this phase's failure modes are all *quiet*: a merge
that drops a line still parses, a vocabulary that is installed but not read still compiles, and a reload that
forgets the overlay still answers — from the grammar, with last run's names missing.

| Test | What it pins |
| --- | --- |
| `an_overlay_adds_names_and_never_takes_one_away` (`spire-core`, unit, on `merged`) | every row of the rule table, and `merged(grammar, {}) == grammar` — an empty overlay is the grammar, not an empty grammar |
| `a_refused_overlay_installs_nothing_and_the_floor_stands` (`spire-core`, integration, `tests/capability_overlay_tests.rs`) | all-or-nothing: a file whose second entry is refused leaves the first one uninstalled, `io.usb` still known and `sensing.pressure` still unknown, and `install` returns the paths |
| `an_installed_name_reaches_every_reader_at_once` (`spire-core`, integration, same file) | `is_known_path`, `categorized_paths`, `capability_catalog` (with the structure rendered) and `unknown_device_roles` — one tree, so a picker cannot offer what a validator refuses and a prompt cannot suggest a name that is refused |
| `the_overlay_is_named_in_the_config_directory_unless_a_file_says_otherwise` + `the_overlay_is_read_from_the_file_a_person_edits` (`spire-esp32`, unit, on the **pure** path rule and the read) | the precedence (`$SPIRE_VOCABULARY_FILE` set / blank / unset) and the read, and that an **absent** file is `None` rather than an empty overlay while an unreadable path is an `Err`. Both pure, so they install nothing: see the note below. Split in two because they are two rules — where the file is, and what reading it answers |
| `a_board_that_needs_a_new_capability_is_refused_and_then_accepted` (`spire-esp32`, integration, `platform/validate`) | **the phase**, through the door a person uses: a BMP280 board with `roles: [sensing.pressure]` is refused with the path named, then accepted after the overlay is installed. Refused **first**, so the test cannot pass on a grammar that already has the name |
| `a_reload_picks_up_a_name_added_while_the_app_was_running` (`spire-esp32`, integration, `tests/platform_reload_tests.rs`) | the live half: the overlay is re-read by `platforms/reload`, so "restart the app" is not part of adding a capability |

**Why the two `install` tests are integration tests, and not unit tests beside the module.** Measured, not
preferred, and the measurement is the mechanism rather than a preference: `install()` writes a process-global, and
the lib's unit tests share one process. The core library's own `the_catalogue_carries_each_paths_structure`
(`app_model/capability_vocabulary.rs:1720`) takes a catalogue and then asks `is_known_path` about every path in it,
so an install landing between those two reads makes a single test observe two grammars — and its test binary's
module doc says so in the same words (`spire-core`'s `tests/capability_overlay_tests.rs:4`–`14`). A test binary of
its own is the remedy, and it is this repository's own precedent: `tests/docs_examples.rs:28`–`31` serializes its
example for the same reason, over `$SPIRE_CONFIG_DIR`. The merge rule stays a unit test in the core because `merged`
is pure — which is why the split is clean rather than a workaround, and also why the `spire-esp32` unit tests above
are written against a pure path rule and a pure read instead of against an install.

No `ui/swift` test belongs to this phase, and that is a claim rather than an omission: the
`capabilities/vocabulary` envelope is unchanged (`{ categories: [{ category, capabilities }] }`,
`platform_tools.rs:260`–`269`) and the bridge already decodes it (`SpireBridge.swift:1460`–`1470`), so the
picker shows an added name without a Swift change. If a Swift test moves, the phase changed the wire and
PROVENANCE has to say so.

## What this phase will not do

- **not a tool that writes the overlay.** A `platform/`-scoped write confined to the config dir is the board
  authoring note's own item 5, and it is a *different* authority from this one: after this phase the refusal
  names a file a person can open, which is the MVP. An agent that could append to the grammar could also
  invent a capability and then satisfy itself;
- **not `spire-code`'s seed.** The capability is shared — `spire-code`'s `capability_vocabulary.rs` is the same
  `pub use` shim — so `install()` is inherited by both apps, while the *call* is per app, because the config
  dir is. This phase wires `spire-esp32` and names `spire-code` as a one-line phase of its own, rather than
  pretending the workspace is two repositories;
- **not a structure a person may redefine.** A user file that restates `io.usb` with `ports: str` is refused, and
  stating that is the point: the alternative is a grammar that can be weakened from outside, which would make
  every "strict on structure" guarantee local to the machine it was checked on;
- **not a seeded copy of the vocabulary** in the config dir, for the drift reason above;
- **not the wizard.** `createProject/ComposeSpec`, the brief screen and `BoardFacts` are a separate track and
  none of them is touched: this phase changes *which names exist*, not how a design is proposed.

## Gates

Two repositories, and the order is a constraint rather than a preference: `spire-esp32` depends on
`spire-core` by path (`Cargo.toml:56`–`57`), so a call to `install()` compiles only against the newer core —
**`spire-core` commits, gates and pushes first**, then `spire-esp32`. That ordering is the price of one shared
grammar, and it is the only coordination this phase needs.

| Gate | What it must say |
| --- | --- |
| `cargo test -p spire-core --lib` | 180 + the one new unit test (181 total, 2 ignored), 0 failed |
| `cargo test -p spire-core` (every target) | every result `ok`, 0 failed, `EXIT 0` — including the new `capability_overlay_tests` target with its 2 |
| `cargo test -p spire-esp32 --lib` | 766 + the phase's unit tests (two rather than the planned one — the path and the read are separate pure rules), 0 failed, 7 ignored |
| `cargo test -p spire-esp32` (every target) | 997 + this phase's four (two unit, two integration), 0 failed, `EXIT 0` |
| `cargo test -p spire-esp32 --test platform_reload_tests` | 2 + 1, 0 failed |
| `cargo test -p spire-esp32 --bin spire-esp32` | 4 passed, 0 failed — unchanged |
| `cargo clippy` in both repos, `--all-targets` | no lint on a line this phase writes |
| `rustfmt --edition 2021 --check` | clean on every line the phase writes; the six pre-existing hunks in `idf_projects.rs` are still pre-existing and still untouched |
| `swift build` / `swift test` in `ui/swift` | unchanged — the envelope did not move |
| rendered trees, goldens | untouched: no scaffold output changes, because no scaffold changes |

## What it costs, stated before it is spent

Two files of production code changed and one new one:

- `spire-core/src/app_model/capability_vocabulary.rs` — `merged`, `install`, the cached reader and the
  narrowed doc comment. The module's 28 existing tests keep passing unchanged, which is the property that
  matters: the vocabulary a binary ships with is the vocabulary it validates with until someone installs an
  overlay;
- `spire-esp32/src/capability_overlay.rs` (new) — the path, the read, the install and the reload, with the
  phase and the `$SPIRE_VOCABULARY_FILE` guard. It is a module of its own rather than lines inside
  `capability_vocabulary.rs` because that file is a shim which *"carries no logic of its own"* (`:11`), and
  the config dir is this app's fact, not the shared crate's;
- `startup_phases.rs` for one phase registration, `platform_tools.rs` for the reload call and five sentences
  that name the file, plus the docs that promised this: `in-app-board-authoring.md:73` and `:99`–`111`,
  `in-app-application-authoring.md:257`–`259`, `composition-format.md:227`, and a Phase 21 section in
  `PROVENANCE.md`. `spire-core` records its half in the module's doc comment and a
  `docs/app-model-roadmap.md` "Phase 3 progress (landed & verified)" entry, which is where that repository
  keeps its record.

The claim, once it lands: **a capability name is a line in a file a person can open, and the only thing a
rebuild is still needed for is a structure.** That is a smaller promise than the one the two notes imply — and it
is the one that can be kept without letting an outside file weaken a grammar the validators depend on.

