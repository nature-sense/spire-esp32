# ESP32 architecture: from a description and a composition to a flashed board

<!--
  How spire-esp32 takes an ESP32 product from a person's answers to a board that runs it — the
  knowledge it retrieves, the prompts it builds, the code it fills in, the changes it amends, and the
  build that decides whether any of it was real.

  Every claim carries a `file:line` that resolves under `crates/spire-esp32/`, so this document can be
  checked against the tree and corrected in the same commit as the code it describes.

  The decision the whole design is organised around: **a model is asked for a decomposition, a person
  approves it, and everything after that is checked by a compiler or a test.** The model never gets
  the last word — the build does.
-->

## The thesis

There are two ways to build firmware with an assistant, and only one of them is reviewable. The usual
way asks a model for code, writes it, then asks a second model whether it looks right. spire-esp32 asks
for a **decomposition** first — the board, the units, the wiring, in a small JSON document — and puts
it in front of a person *before* a line of C++ exists. Everything downstream is then either
deterministic (the scaffold), or generated and gated (the fill, the component stubs), or generated and
verified with rollback (the amend loop).

Three properties fall out of that, and recur in every section below:

- **The design is data, not prose.** An `ApplicationSpec` is JSON that a tool validates against six
  rules and a person approves (`src/build/application_spec.rs:244`, `:300`). The application carries it
  in the tree **twice**: `composition.spire`, the YAML a person opens and edits, and
  `SPIRE.application.json` beside it, the record everything else reads — written *from* the composition,
  so what the fill phase writes is the composition that was reviewed rather than one it invented, and the
  two can never state different designs (`src/build/idf_projects.rs`). What neither file keeps is the
  design's own history — the graph does: `composition_history`
  (`src/subsystems/project/composition_history.rs`) appends a version node whenever a decomposition is
  stored that differs from the latest, carrying the rendered `composition.spire` and the fingerprint the
  decision carries for it, so a design has a diff and a rollback the two files never had.
- **Every generated file has a gate.** A component's protocol is gated by its *own host test* — plain
  `cmake`/`ctest`, no board, no chip, no IDF — so it is checked in seconds
  (`src/build/idf_projects.rs:1847`). An application adds `idf.py build`; a free-text change adds host
  and (when a board is connected) target tests, with a byte-for-byte rollback on any regression
  (`src/build/modify_code.rs:428`).
- **Every prompt is assembled from facts on disk.** The board, the library's own `SPIRE.md`, the
  component registry and retrieved reference material are the ingredients; the model is told which
  ingredient is the bytes and which is only the structure (`src/build/idf_projects.rs:2001`).

## The two things a project can be

Only two project structures are recognised, and the difference decides which of the phases below even
run:

| | **component library** (`idf_library`) | **application** (`idf_application`) |
|---|---|---|
| Recognised by | `set(SPIRE_PROJECT_STRUCTURE idf_library)` in the root `CMakeLists.txt`, checked by `declares_library` (`src/build/idf_projects.rs:1406`) | `SPIRE.application.json` in the root — `APPLICATION_FILE` (`src/build/idf_projects.rs:86`) |
| Scaffolded by | `library_scaffold` (`src/build/idf_projects.rs:307`) | `application_scaffold` (`src/build/idf_projects.rs:395`) |
| Holds | `components/*`, each one device or algorithm | `main/` — the wiring, the spawns and the board facts — plus the composition's own components: **one per actor**, and the shared message types |
| Its architecture lives in | `SPIRE.md` (`HINTS_FILE`, `src/build/idf_projects.rs:82`), shipped from `templates/esp-idf/hints.md` (`:139`) | `composition.spire` — the reviewed decomposition a person edits — with `SPIRE.application.json` beside it as the record generated from it |
| Fillable at creation | nothing — `fill_roots: Vec::new()` (`:357`); components arrive later as stubs via `add_component` (`:1807`) | `main/` and `components/` — `fill_roots: vec!["main", "components"]` (`:529`) |
| Everything else | structural: "an architecture that a model can edit is an architecture that drifts" (`:301`) | structural: `CMakeLists.txt`, `sdkconfig.defaults`, `main/CMakeLists.txt`, `README.md`, and each emitted `components/<name>/CMakeLists.txt` (the `REQUIRES` the scaffold names from the design) |

The three **framework** components — `toolkit`, `ramen`, `actors` — are *shipped*, not generated and
not vendored, so they are deliberately absent from every scope a model may write: `add_component`
refuses them by name (`src/build/idf_projects.rs:1826`; `FRAMEWORK_COMPONENTS` at `:262`),
`component_scope` returns nothing for them (`:1879`), and `component_edit_request` refuses too
(`:1943`). Upgrading the framework means replacing it in the template, so an edit would live in one
project and nowhere else — and a library scaffolded *before* that change is brought level with the
template by re-materializing it **from the scaffold itself** rather than by copying bytes by hand
(`cargo run -p spire-esp32 --example rematerialize_library -- --dry-run` prints the delta first).

## The pipeline in one picture

```
  composition.spire ─▶ ┌──────────────────┐  spec (JSON)  ┌────────────┐
  (a file a person     │ createProject/   │ ────────────▶ │  a person  │
   wrote or edited)    │ ParseComposition │               │  reviews   │
                       └──────────────────┘               └─────┬──────┘
                          no model in this step                 │ approved
                          │                                   ▼
                     ┌────┴─────┐                    ┌──────────────────┐
                     │ LlmActor │                    │ createProject/   │  deterministic:
                     └────┬─────┘                    │ Scaffold         │  tree + the spec
                          │ Coding role              └────────┬─────────┘
                          │                                   ▼
        ┌─────────────────┴──────────────┐         ┌─────────────────────┐
        │  fill / amend prompts          │◀────────│ main/ + components/ │
        │  (board, SPIRE.md, RAG, header)│         │ are fillable        │
        └─────────────────┬──────────────┘         └─────────────────────┘
                          ▼
        ┌──────────────────────────────────────────┐
        │ gate: host test (cmake/ctest)            │
        │ then: idf.py build   then: idf.py flash  │
        │ a regression rolls back byte-for-byte    │
        └──────────────────────────────────────────┘
```

The tools a caller (the wizard, or the model itself) drives, in order:
`createProject/BriefApplication` (the description-first flow's own first step), then
`createProject/ParseComposition` (a `composition.spire` in — a file, not a model), `createProject/Scaffold`,
`createProject/GeneratePlan`, `createProject/ExecutePlan` (or `createProject/Fill`),
`createProject/VerifyApplication`, `createProject/FinalizeManifest`, `createProject/RepairFromBuild`;
then the three editing entries — `idf_apply_design` (write the design's components as stubs),
`idf_component_edit` (fill one component) and `modify_code` (its RPC method is `modify/code`) — and
finally the build/flash path. RAG is reached through `rag/*` and the component registry through
`registry/search` and `registry/component`.

## 1. One LLM actor, two roles, two call structures

Every model call in the application goes through **one** `LlmActor` with **one** config and client —
the coordinator never owns an HTTP client. A call is a
`LlmMessage::Complete { prompt, role, reply_to }` (`src/actors/coordinator.rs:320`), and the `role` is
the only thing that differs between a design and a rewrite:

- `LlmModelRole::Planning` — the decomposition, and only that (`src/actors/coordinator.rs:6171`).
- `LlmModelRole::Coding` — every whole-file rewrite and every free-text answer (`:322`, `:366`).

Two helpers wrap the send, and the distinction between them is a bug that was actually paid for:

- **`llm_rewrite`** (`src/actors/coordinator.rs:314`) asks for a *whole file* and validates the reply
  as C++ through `cpp_syntax_check` (`src/build/generic_helpers.rs:2896`). A truncated or garbled
  answer is caught before it can be written, and **one retry feeds the syntax errors back** so the
  model can correct itself. It returns `(content, passed_structural_check)`; a caller that writes
  unattended must refuse a `false`.
- **`llm_text`** (`src/actors/coordinator.rs:360`) asks for text with no structural assumption, and
  only strips code fences (`src/build/generic_helpers.rs:2940`). It exists because a **list of paths
  is not C++**: checking it with `llm_rewrite` meant the structural check *always* failed, silently
  burning a retry and handing the caller the **retry's** answer instead of the model's first one. A
  fake-endpoint test caught exactly that, and the comment at `:353` records it. Anything that is not a
  file rewrite uses `llm_text`.

Both helpers are used by `plan_rewrites` below, and the choice of which is per **step**, not per tool.

## 2. RAG: where retrieved context comes from

### The corpora

The bundled manifests are one list in one place — `BUNDLE` in `src/actors/rag_bundle.rs:49` — because
three things read it and none may drift: `rag/install-bundle-manifests`, the manifest-parse test, and
the live ingest test. Two families:

- **Spire corpus**: `spire-idf`, the component library an ESP-IDF application is built on.
- **Embedded corpora** are what generated firmware is written against: `esp-idf`, `esp-idf-lib`
  (ninety-odd device drivers), `esp-bsp`, `m5unified`, `esp-dl` (the on-device inference runtime),
  `waveshare`, `lvgl`.

and a third entry that is neither, listed last in the same `BUNDLE` array (`:49`):

- **`device-facts`** (`DEVICE_FACTS_CORPUS`, `src/actors/rag_bundle.rs:92`) — one document per **key**:
  a **part number** stating that part's *own* protocol (command words, framing, checksum, malformed
  replies), or a **board name** stating that board's wiring (pins, expander lines, rails). It is the
  only corpus whose documents are shipped beside the manifest rather than selected from a tree: the
  manifest points at `docs` relative to its own directory. `resources/device-facts/*.md`
  (`FACTS_DOCS`, `:144`) are compiled in with `include_str!`, and a file sitting in the directory
  without an entry there is **not shipped at all** (`:36`). `install_into` writes each manifest to
  `<store>/<corpus>/ingest.yaml` and the facts to `<store>/<corpus>/docs/` (`:214`).

- **`spire-idf`** is the opposite: nothing is copied. Its manifest carries
  `SPIRE_LIBRARY_ROOT_PLACEHOLDER`, and `install_into` substitutes the root resolved by
  `library::library_root()` — `$SPIRE_LIBRARY_ROOT`, else `<repo>/idf/` — so the corpus globs the
  embedded `idf/` project's **live** tree (`**/SPIRE.md`, `**/README.md`, `**/API.md`). Excludes trim
  the vendored LVGL checkout, build output, the build harness, host tooling and component tests. A
  document added to the library therefore reaches the next ingest with no list to update. The same
  resolver is what the icon bar's **Component Library** opens as a project
  (`spire_library_root`, `src/ffi.rs`) and what `CreateProjectSheet.defaultLibrary` puts in an
  application's library field, so the corpus, the icon and the scaffold cannot name different trees.

### Why two corpora are asked together

This is the load-bearing retrieval decision, and `src/actors/rag_bundle.rs:30` states it as the reason
the corpus exists:

> a device the library does not carry is not in it (there is no `sht20` in `esp-idf-lib`, only `sht3x`
> — a different device with different commands), and the bytes live in the `components/*/*.c` files
> those manifests exclude.

So a library corpus can answer *"has somebody written this device, and how is it driven"* but **not**
*"what are the bytes for this part"*. The seam asks two questions to two corpora, and labels which is
which. `component_device_lookups` (`src/build/idf_projects.rs:2078`) derives them from the component's
own code:

- the **part number alone** → `DEVICE_FACTS_DOMAIN` (`"device-facts"`, `:2045`) — keyed by part number,
  one document per part, so the query is the name. The ranking is **not** trusted with the key: the
  seam asks for the whole corpus, promotes the document named for the part to the front
  (`promote_part_document`), and records only that one as a fact. A live batch was answered `axp2101`
  with `bmi270.md` and `ili9342` with `gt911.md`, and wrote both into their specs before this existed;
- the **device in prose** → `DRIVER_PRECEDENTS_DOMAIN` (`"esp-idf-lib"`, `:2049`) — a corpus of code,
  matched by description.

A **library** component gets neither: it has no device behind it, so either query would return whatever
shares a word, and prompt noise is worse than a missing section (`:2073`).

### The seam: pre-fetched, not a tool

`retrieve_component_reference` (`src/actors/coordinator.rs:1032`) makes both lookups **before** the
prompt is built, because the edit runs through `run_code_modify`, whose loop is one prompt with no tool
calls — a model that wanted to look the device up could not (`:1012`). Concretely it:

1. asks `component_device_lookups` for the two queries — `None` for a library, which returns
   `ComponentReference::none()` immediately (`:1044`);
2. resolves the RAG actor through the registry and the `RagMessage` channel, ignoring every failure;
3. queries each corpus with `rag_query_corpus` (`:1229`), which sends
   `RagMessage::Query { domain, query, top_k }` and **returns an empty vector on any error** (`:1246`);
4. labels each result set with `reference_heading(role, corpus)` (`src/build/idf_projects.rs:2126`) —
   e.g. *"The device's own protocol, from the device-facts corpus (`device-facts`)"* (`ReferenceRole`,
   `:2102`) — versus the comparable-driver heading;
5. formats them with `format_retrieved_reference` (`:2136`), which **drops any section with no
   non-empty chunk**: a heading with nothing under it does not read as "unavailable", it reads as "the
   facts are: nothing" — which would have the model write a driver from the label alone (`:2132`);
6. reports `answered`, **per corpus**, because the situation this seam was built for was not an error
   but a *wrong answer*, so "the facts answered and the precedents did not" must be distinguishable
   from "neither answered" (`src/actors/coordinator.rs:1096`).

`domain` is an **override that replaces the pair with the one corpus it names** — what keeps a corpus
selectable from the UI — and the query follows the corpus: naming `device-facts` asks by part number,
anything else in prose (`:1023`, `:1057`).

**Best-effort by design** (`:1028`): no actor (the standalone binary), no embedder, an undeliverable
send, a retrieval that errors — every one is *empty rather than a refusal*. A protocol must still be
writable with no corpus. The caller reports which it was; the edit never fails because knowledge was
missing.

### How the retrieved material reaches the prompt

`component_edit_request` (`src/build/idf_projects.rs:1926`) frames the retrieved markdown **once**, so
both the driver and the library prompts carry the same caveat (`:2001`):

- it is *reference, not instruction*: "if it disagrees with the user, the user is right";
- the two kinds of section are **not interchangeable**: *this part's own protocol* is where the command
  words, framing and checksum come from — use its bytes; *somebody else's driver for a comparable
  device* gives only the structure (naming, bus idiom, reporting) — "a comparable part's command word looks
  right and is wrong, so take its idiom and not its commands";
- if no section states this part's own protocol, the model has the structure and **not** the bytes: write
  no command word, register address or checksum it was not given, and say which fact was missing.

Headings alone are not enough — an unlabelled blob of retrieved code invites exactly the copy that must
not happen (`:1996`).

> **Evidence in the tree:** `resources/device-facts/` carries a near-miss pair deliberately
> (`sht20.md` beside `sht30.md` — one family, same CRC polynomial, different addresses, command words
> and framing; `src/actors/rag_bundle.rs:118`). `tests/rag_fill_tests.rs:279` prints the measured
> ranking for every document and pins the consequence: the embedding puts a near-miss first for some
> parts (`axp2101` was answered by `bmi270.md`, `ili9342` by `gt911.md`), so the seam **promotes the
> document named for the part** and records only that one as a fact, while every chunk stays labelled
> with its source and the neighbour stays in the prompt as context. `tests/idf_component_edit_tests.rs:284`
> pins that the neighbour still shows up in a `top_k = 3` result and is *labelled and caveated* rather
> than silently preferred.

### The rest of the RAG surface

`rag/*` is the general interface: `rag/install-bundle-manifests`, `rag/list-domains`,
`rag/list-manifests`, `rag/search`, `rag/find-interfaces`, `rag/set-domain`, `rag/list-sources`,
`rag/ingest-graph-config`, `rag/reingest-graph-config`. Only the component-edit seam uses RAG
*implicitly*; everywhere else it is an explicit tool call the model chooses to make. Note that the
ingest path needs a **real embedder** — `NoopEmbedder` **fails every call on purpose**
(`tests/rag_fill_tests.rs:68`), so there is no keyword fallback to degrade to
(`tests/idf_component_edit_tests.rs:74`).

## 3. A description becomes a brief; a composition becomes a skeleton

### 3a. `createProject/BriefApplication` — the design brief

The **description-first** flow (`BoardResourceFlowView`) opens on the person's own words rather than a
board, and this is the handler behind its first step: `handle_create_project_brief_application`
(`src/actors/coordinator.rs`), whose LLM leg reaches the model through `plan_completion` — the one
place in the coordinator a leg asks the Planning model for anything.

A description goes in and a **`DesignBrief`** comes out — `summary` (the application in a paragraph),
`framework` (derived, confirmed later at the board step), `requires` (the **capabilities** the
application needs, as paths `capability_vocabulary::is_known_path` accepts), `suggests` (advisory unit
names), **`points`** (the description read against the six fixed points — `BRIEF_POINTS` — each carrying
what the text **said** and what was **decided** where it said nothing) and **`forks`** (at most
`BRIEF_FORK_CEILING` — two — decisions whose answer would change which capabilities the application is
given, each a pick between named alternatives that carry the `requires`/`suggests` they would add). It
names **no** board, resource, driver or wiring edge: those are the board and resources steps' to decide,
and a brief that guessed them would be a decomposition nobody asked for.

**The model drafts; the person edits.** A brief does not report what is missing — that is a judgement
about how much a description left open, and eight live reads of one unchanged 11 KB text returned 0, 1,
1, 0, 3, 1 `gaps` entries (and 0–6 again under greedy sampling), where `requires`, `suggests` and
`summary` were identical every run. So the *count* is gone rather than bounded: every description is read
against the same six points, what is open is **which `decided` cells are filled**, and the one thing left
as a question is a fork — answered by **picking**, which merges the choice's capability paths into the
brief the later steps read (`BoardResourceFlowState.resolvedBrief`, so the model's own reading is never
overwritten). `tests/brief_repeatability_live_tests.rs` is the harness that measures this against the
real model.

The checks are on what a person **cannot see** on screen: every `requires` path — the brief's own and the
ones its choices carry — against `capability_vocabulary::is_known_path`, because an unknown path is a
**misspelling** rather than a new capability; each `points` entry naming one of the six ids, once; and
each fork keeping to the ceiling with at least two choices that differ in what they bring. Everything
else is prose, so the phase is **ask, parse, check, repair** — `brief_application` in
`src/build/application_spec.rs`, with a canned `call` and no live model, so the leg is provable without an
endpoint at all. A point the model
**left out** is deliberately not a problem — it draws as a blank row under a label the person can read. The
brief is a **guide, not a gate**: its `requires` drives the `Needed` badges and the board-fit readout in
later steps, and it never disables Continue.

### 3b. `createProject/ParseComposition` — the design, read from a file

The design is a **file**. `handle_create_project_parse_composition` (`src/actors/coordinator.rs`) takes the
contents of a `composition.spire` and answers with the validated spec plus the exact line the application
will state its framework with, so what a person reviews is what gets scaffolded. A `composition.spire` is
the same file the scaffold writes and a project is edited through, so opening one and reviewing it is the
same review, by the same rules a file on a tree is read by.

**It is opened in the project, not before one exists.** An ESP-IDF application is created as a *skeleton* —
a name, a place and a library, filled in on the same form every other row uses (`CreateProjectSheet`) — and
the pane that owns the tree (`ApplicationDesignCard`) is what offers the composition: open it, review it,
and **scaffold in detail**, which is this pipeline run over the root that already exists. The pane's
other door produces that file instead — a board off the catalogue, a sentence, and the assistant in
the pane calling `createProject/ComposeApplication` (see `in-app-application-authoring.md`) — and lands
in this same review, because the file it writes is read back through this door. Approval still
comes before the fill and the build, and it now comes after the tree — which is where the file it approves
actually lives, and where the units it names are written. A skeleton is scaffolded with **no** composition
on purpose: a tree that wrote an empty one would be claiming a design it does not have, and nothing could
then tell an undesigned application from a designed one.

Nothing is written, and no board, library or description is needed: **a composition states its board**, so
this door cannot be asked for a board it would have to guess. Two refusals are **by name**, before any tree
exists:

- **It does not parse → refuse.** `parse_composition` (`src/build/application_spec.rs`) is the same parser
  `idf_projects::read_application` reads a project's own file with;
- **It parses and does not hold together → refuse**, with every broken rule at once
  (`idf_projects::design_that_holds_together` — the rules below).

### 3c. What a composition states

A composition is a typed **`ApplicationSpec`** (`src/build/application_spec.rs`): `framework` (`actors` or
`ramen`, with a one-line `justification`), `board` (chip, BSP, HAL), the `resources` it composes against,
`units` and `wiring` — and, when it has them, a `description` in prose for the application and for each
unit, which is carried into the generated headers as documentation rather than read by `validate`.

`validate` checks the six rules, each one a failure that would otherwise reach the compiler or a board:

1. one framework, and one unit per id;
2. every actor states a `message`, and every ramen stage a `pulls`/`pushes` — plus the **pump's** period
   (`every_ms`), which only the stage a chain starts from may state;
3. every reference resolves, and a dataflow has no cycle;
4. every component is framework-agnostic — it knows no pins, address, task, mailbox or framework;
5. every driver has a `library`/`published` resource of its own name — where its bus and address live;
6. nothing invented and unused — plus a **declared resource** behind every device a unit reaches, with
   **exactly one owner** for each such device.

Because the rules live in `validate` and not in a prompt, they are provable with no model at all.

The field-by-field reference for the file is `docs/composition-format.md`, and
`docs/example-composition.spire` is a fully annotated composition that exercises nearly every field.
The words themselves — library, component, unit, resource, `via:`, `source:` — are in
`docs/glossary.md`, which is the page to hand someone who is about to write their first one.

### 3d. `createProject/Scaffold` — the skeleton, deterministic

The spec handed to `application_scaffold` (`src/build/idf_projects.rs:395`) is **optional**, and its
absence is a structure rather than an error: a creation passes none, and what it writes is a skeleton — the same
files, with a blank `main/main.cpp`, an application component whose `REQUIRES` block says it has not been
designed, and **no** `composition.spire` and no `SPIRE.application.json`. With the approved spec, the model
is out of the picture and it renders the templates and adds the records; re-running it with a design over a
root that is already a skeleton is the ordinary second step, because `design_for_scaffold` finds no
composition there and so the caller's design *is* the design.

- `CMakeLists.txt` — states `set(SPIRE_APPLICATION_FRAMEWORK …)`, read back by `declared_framework`
  (`src/build/application_spec.rs:1060`) so no later reader has to deduce the choice from the structure of
  `main/`;
- `sdkconfig.defaults`, `main/CMakeLists.txt`, and `main/main.cpp` — the blank entry point without a
  design, and the **written wiring** with one (see [`application_main`] below);
- `README.md`, the spec rendered as `composition.spire` (YAML — the file a person opens, and the **first**
  writing of it: a scaffold never renders over a composition that is already there), and re-serialized as
  `SPIRE.application.json` (`structural: true` — the record follows the composition, so changing the
  design means editing the composition, not the record of what was designed);
- one `components/<unit>/` **per unit** — an actor, or a ramen stage — each arriving as a *whole*
  component: a `CMakeLists.txt` and a `test/CMakeLists.txt` that are **structural** (the scaffold names
  `REQUIRES`, the framework, the library and the fakes from the design), and a stub
  `include/<unit>.hpp`, `src/<unit>.cpp` and `test/<unit>_test.cpp` that are the **fill's**
  (`unit_component_files`, `:981`) — the header sits **flat** under `include/`, the one layout every
  component in the tree uses, so an application unit is reached exactly the way a driver or a library is
  (`<unit>.hpp`);
- `components/messages/` — the shared types, a `library`-kind component beside them and split the same
  way: its manifest, its host-test build and its one translation unit (the **compile check**, which
  includes the header and nothing else) are structural, and the header and the cases are the fill's;
- `main/idf_component.yml`, generated by `application_manifest` for the board's BSP and any component
  the design marked `published` (`:1976`); it lives in `main/` deliberately, because a component's own
  manifest is what the IDF component manager injects into that component's `REQUIRES`, so `main.cpp`
  may include the BSP's headers without `main/CMakeLists.txt` naming them.

#### Why each unit is a component of its own

An actor is a message type, the state behind it, a mailbox and a task; a ramen stage is what it pulls, what
it pushes and the code between — and both are what an ESP-IDF component already is. So the scaffold gives
each one `components/<unit>/`, leaves `main/` the wiring, the pump and the board facts, and names the units
in `main/CMakeLists.txt`, which is structural. A unit's own dependencies (the library components it `uses`)
are then that component's `REQUIRES`, not `main/`'s — and a library component is also a **member of the
unit's own class** in both frameworks, because the code that would reach it runs once per value: an
actor's `on_message`, a stage's port lambda. What such code cannot do is keep anything, so the component
it wraps is declared beside it rather than constructed inside it.

**A chain's pump is written too.** A ramen chain is pumped from outside it, so `main/` is where the loop
lives: `ramen_chain_source` names the stage the chain starts from (the stage that states `every_ms`, or the
first source), that stage's header declares `bool pump()`, and `main/` runs one `spire::Task` calling it —
paced by the period the design states, or flat out (one tick between passes) when it states none. One task
runs the whole chain, because pushing is synchronous: the stack it is given has to hold every stage
downstream, which is exactly the number the design does not state and the scaffold therefore does, saying
whose number it is. `app_main` parks afterwards rather than returning — the stages are its locals and the
pump holds their addresses.

It emits the **whole** component rather than only the manifest, for the reason the library's own components
arrive whole: a build file names the architecture — which framework, which library components, which fake
FreeRTOS, which fake bus — so the build files are the tool's and the fill may not invent one, while the
class, the source and the cases are exactly what a `TODO` stands in for. Each stub **compiles as it
stands**, which is what makes a scaffolded tree a starting point rather than a description of one.

The **shared types** are in `components/messages/` — the one component every unit names — and that is not a
convenience: a sender holds `spire::ActorRef<Receiver::Message>`, so the type on an edge belongs to the
**receiver**, and in the worked example `Tick` is the message of two actors. A type that lived in the
sender's or the receiver's component alone would be a type the other could not name. The same holds one
framework over: a ramen stage pushes the value on an edge and the next stage pulls it, so the value belongs
to neither stage's component. The names come from the design in both cases; the fields never do.

The **framework** a unit is written in decides the harness, and nothing else about the layout: an actor's
host test links the framework's sources and the fake FreeRTOS underneath them, while a stage's links no
framework source at all — ramen is a header, and a chain is a chain of calls. `unit_component_files`
returns nothing when the design has no units, and `fill_roots` still names both trees — a composition that
states no units is written by the fill, and its units land in `components/` the same way.

Rendered above the file lists, both prompt blocks state the layout so the model does not have to infer
it: each framework block carries its own per-unit-component rule — an actor's message, a stage's
`in_<value>`/`out_<value>` ports — and where the shared types go (`framework_prompt_block`, `:2283`), and
the composition block names each destination header beside its message or its edges and its `uses`
(`composition_block`, `:2453`).

Which design those files are rendered from is **not** the caller's to decide: it is the tree's when the
tree already states one, because a design changes by editing `composition.spire`
(`idf_projects::design_for_scaffold`) — the spec the caller is still holding is used only for a tree
that states none. When that file decides and the caller's copy differs, the drop is **reported, not
inferred**: the sentence comes back on the reply (`ScaffoldSpec.design_warning`) and the wizard shows
it, so a decomposition a person reviewed is never silently replaced by another.

Exactly one file is **not** structural:

```rust
structural: path != "main/main.cpp",   // src/build/idf_projects.rs:445
```

"**`main/main.cpp` is the product, not the scaffold.**" The first live run is why this is not a matter
of taste: with the product file locked, the model's plan was executed and every write was refused with
"a locked structural file", leaving a scaffold that could never become an application (`:397`). Hence
`fill_roots: vec!["main", "components"]` (`:529`) — the two trees the composition occupies — with the
warning that an *empty* list means the opposite of what it reads as — the guard treats it as
"everything is writable" (`:453`). The component manifests are structural, so the model writes the
headers and sources and nothing about the architecture.

#### What `main/main.cpp` arrives with

Writable, and **not blank**: `application_main` (`src/build/idf_projects.rs:693`) renders `app_main`
from the composition, because the wiring is the one part of it a fill could not be trusted with. The
SEN66 reader's live run is the evidence — five files, three distinct violations of one contract (a
namespace renamed to `sen66_clock`, a peer ref declared `&&` where `main/` passed an lvalue, a registry
handed to one actor and not to the peer that resolves it) — and each is a *disagreement between files*,
which a repair loop that rewrites one file at a time cannot converge on. A constructor and its one call
site are one decision, so both are written here:

- the **spawn order** puts every receiver before its sender, and every actor on a **cycle** first — it
  needs no ref, because `init()` resolves its peers by name, so it is handed `*scheduler.registry()`;
- each call's **arguments are the header's parameter list** — the peers in `sends_to` order, or the
  registry where the design states a cycle, then a `<driver>::BusHandle` per device the unit wraps;
- a ref nobody reads is **not bound** to a local (an unused variable is a warning the build may refuse);
- each device's handle is **open where the board states the pins**: `main/board.hpp` opens the bus on
  those pins and adds the part at `board::k<Part>Address`, and `app_main` hands the unit what that
  returned, in the position the header declares. Where the catalogue entry gives no pins the handle is
  declared **value-initialised** with a `TODO` — the same placeholder a unit's own host test passes — so
  the tree compiles before the last board fact is filled in, and the `TODO` says which one that is.

`the_scaffolded_wiring_spawns_each_actor_with_the_constructor_its_header_declares` and the SEN66
scaffold test compile the result with `-fsyntax-only` against the framework's include trees and its fake
FreeRTOS, so a header and a call that drift apart fail in `cargo test` rather than in a device build.

The **library** scaffold is the mirror image: `library_scaffold` (`:307`) writes the framework
components and `SPIRE.md` structurally with `fill_roots: Vec::new()` (`:357`), because nothing is
fillable at creation — a protocol component arrives later as a stub via `add_component` (`:1807`).

`add_component` writes the stub files from `component_files` (`:1607`) and returns what is *left to
do*, not just what it wrote: for a driver, "the protocol — command framing, checksums, word and field
order — read off the device's datasheet, then proved against a fake bus", tested at
`components/<id>/test` on the host (`:1845`); for a library, "the code — what it computes, its inputs
and its outputs, and the cases where it refuses", pinned by an ordinary unit test (`:1852`). The
manifest, the bus seam and the fake bus are the **tool's**: "a model that rewrote its own bus layer
would be a model whose work nothing could check, and one that edited its test harness could make its own
failures disappear" (`component_scope`, `:1870`).

## 4. Code filling: the skeleton becomes a product

"Filling" is two different jobs with two different prompts, and conflating them is how a project ends
up as neither.

### 4a. Filling an application — `generate_fill_plan`

`generate_fill_plan` (`src/subsystems/project/project_creation.rs:677`) asks the model the **planning**
role is assigned to (one profile: model + endpoint + key + budget) for
a JSON list of steps (`write_source_file`, `create_directory`, `declare_dependencies`, `build`, `test`,
`parse_and_validate`, `tool_call`) that it will then execute through `createProject/ExecutePlan`.

The context is the point, and it is all facts read from disk *at plan time* — the tree does not exist
yet, so nothing is read from the scaffold (`:765`):

- **`library_hints`** — the library's `SPIRE.md`, introduced as *"how the library this project builds
  on says it is meant to be used. Its author wrote this down, it is the architecture, and it is not in
  the code. Follow it."* (`:771`). Read from the **library** root for an application, and from the
  project's **own** root for a library (`:766`); a brand-new library has written nothing down, and
  "that is not a gap to paper over — it is the truth about it" (`:761`).
- **`framework_prompt_block`** (`src/build/idf_projects.rs:824`) — the framework's idiom, from the
  decomposition when there is one, and otherwise from the line the application itself states
  (`:806`). A tree that states a framework this build does not know is **refused** rather than planned
  around (`:786`).
- **`composition_block`** (`:973`) — the reviewed decomposition, rendered back into the prompt, plus
  **`component_apis`** (`:923`), the actual headers of the components the composition calls. "A design
  says which components exist; only the headers say what to call on them, and a live run wrote a
  plausible API that did not exist" (`:838`). When an `actors` wiring has a **cycle**, the block says so
  and names the path, and hands over the `spire::Registry` (`*scheduler.registry()`, passed as the
  actor's `const spire::Registry&` constructor argument) — a cycle is the one edge an actor *cannot* wire
  by constructor injection, so it is resolved by name in `init()`. The library makes that structural:
  `Registry` has no public constructor, so a singleton, a static accessor or a stack temporary is a
  **compile error** rather than a silently empty index.
- **`composition_rules`** (`:851`) — three prohibitions, each one a live failure promoted to a rule:
  write every unit in the **framework's own idiom** (for `actors`, `spire::Actor<Message>` +
  `on_message` on a `spire::Scheduler`, with `spire::Registry` resolving — in `init()` — a peer you were
  not handed a ref to — *not* a bare FreeRTOS `while (true)` loop and *not* an
  `xTaskCreate` per unit); the design's components belong to the **library** — include them, and do
  **not** declare your own class in `main/` for a component the design names ("a second copy of the
  same driver is free to disagree with the first"); and **use only the methods the headers declare** —
  a component whose header offers only what a stub offers has no read API yet, so write the `TODO` and
  do not invent `read(...)`.

The framing is emphatic and load-bearing: *"THE COMPOSITION IS THE ARCHITECTURE — implement it, do not
approximate it."* A live run was handed the reviewed `actors` decomposition, the framework's idiom and
the library's own headers, and answered with one flat FreeRTOS poll loop plus its own `Sps30`/`Sht20`
classes (`:849`). The rules and the concision/anti-loop instructions ("a truncated or looping response
is a hard failure") exist because that happened.

Two structural guards sit above all of it:

- **The tree says what it is.** Every application-specific block is gated on
  `structure == IdfApplication`, and because that field is `#[serde(default)]` a hand-built spec can
  silently deserialize as `native`. So `SPIRE.application.json` is also consulted: "the file is the
  fact, the field the claim" (`:697`). This is not hypothetical — it cost two live runs.
- **Filling is atomic.** No LLM → a fatal error, and nothing is scaffolded. "No deterministic template
  fallback is permitted: a new project is only written once a real plan exists" (`:672`).

### 4b. Filling a component — `component_edit_request`

A component's protocol is filled and amended by **one** path, `component_edit_request`
(`src/build/idf_projects.rs:1926`), which builds either `driver_edit_request` (`:2185`) or
`library_edit_request` (`:2267`) from the same four sources:

| Source | Where it comes from | Where |
|---|---|---|
| **The header as it stands** | `components/<id>/include/<id>.hpp`, read verbatim — the API the fill must not change | `:1963` |
| **What the library says** | the library's `SPIRE.md`, introduced as the architecture to follow — or an honest note that nothing is written down yet | `:1952` |
| **What the user knows** | the caller's `instruction` when non-empty; else the retrieved reference material is declared "the only source of facts"; else a kind-specific instruction to **leave the `TODO`s in place** and invent no command word, register address, checksum, algorithm, unit or constant | `:1970` |
| **Reference material** | the labelled, pre-fetched RAG sections — see §2 | `:2001` |

The precedence is deliberate and stated in the code: "the user's own words win; then reference material
— which is a *source of facts*, like the user's words, so its presence is what makes the protocol
writable; and only when there is neither is the model told to invent nothing" (`:1965`).

The **gate** is the component's own host test — `components/<id>/test`, built and run on the host with
no board, no chip and no IDF, so a protocol can be written and checked in seconds rather than in the
minutes an `idf.py build` takes (`src/actors/coordinator.rs:895`). The chip build is the *second,
optional* gate: it catches what a host test cannot (a wrong `REQUIRES`, a link error against the real
IDF driver) and runs only when the caller names a chip. When it does not run, the report says so rather
than implying the code was checked against one (`:999`).

## 5. Code amending: `modify/code` and every path that shares it

`modify/code` (`src/build/modify_code.rs:4`) is the third use of the modify spine — where autofix is
driven by compiler diagnostics and the HAL cascade by a drift report, this one's prompt is the
**user's own words**: "make the sampler emit 200 Hz", "rename this flag", "add a timeout". The structure is
three steps, and the third is what makes the first two safe:

1. **Plan** — the model reads the request and the files in `scope` and returns a complete rewrite per
   file;
2. **Apply and verify** — the project must still build, and the tests that can run must still pass;
3. **Restore** — anything that made the project worse is reverted **byte-for-byte**.

### 5a. Planning is two LLM steps, with two different validators

`plan_rewrites` (`src/actors/coordinator.rs:845`) was written once and shared, because "every
interesting part of it is a *detail*" and a second copy is a second place for those details to be
forgotten:

1. **Which files?** `modify_scope_prompt` (`src/build/generic_helpers.rs:3380`) lists the candidate
   files and asks for one path per line, or the word `NONE`. It is answered with **`llm_text`**, not
   `llm_rewrite` — "this answer is a list of paths, and checking it as C++ made every reply fail the
   structural check" (`src/actors/coordinator.rs:858`). The reply is then filtered through `select_files`
   (`src/build/modify_code.rs:129`): the model chooses from what it was given and *does not get to name
   a path of its own* (`src/actors/coordinator.rs:842`).
2. **Rewrite each file.** `modify_code_prompt` (`src/build/generic_helpers.rs:3356`) asks for the
   **whole file** in one ` ```cpp ` block, with the narrowness that makes a verified change possible:
   "make the smallest change that carries out the request, and keep every other line, signature,
   include and behaviour **byte-identical**: do NOT reformat, do NOT reorder includes, do NOT rename
   anything the request did not name... If the request needs no change in this file, return the file
   exactly as it is." Each reply goes through **`llm_rewrite`**, so the tree-sitter parse is the check
   — and a rewrite that does not parse, is empty, or equals the current file is **skipped, never
   written** (`src/actors/coordinator.rs:882`), because this runs unattended.

A free-text change is a single coherent intent, so the plan is handed to the spine **once** and never
re-derived: "a second round would just re-apply the same rewrites" (`src/build/modify_code.rs:27`).

### 5b. The verify spine and the rollback

`run_code_modify` (`src/build/modify_code.rs:428`) hands the plan to `run_modify_loop` with a
`CodeModifyBackend` (`:63`) — the trait the coordinator implements over the real LLM and build/test
actors, and the tests implement with a script:

| Backend leg | What it is |
|---|---|
| `plan(prompt, scope)` | the rewrites, or `None`/empty — "a failure to show the user, not a silent no-op" (`:64`) |
| `build()` | compile, errors grouped by file |
| `host_tests()` | `None` when there is nothing to run |
| `target_tests()` | `None` when no board is connected — which is exactly what makes a run host-only |

Every file the model proposes is backed up before it is written; `revert` (`:407`) writes the original
bytes back and marks the cached measurement stale. Verification reports **how far it reached**
(`Verified`, `:50`):

- `Verified::WithTarget` — "verified: build, host tests, and target tests" (`:213`);
- `Verified::HostOnly` — build and host tests, plus a caveat, because a run that never reached the
  hardware must not be presented as fully verified (`:215`).

The round is the unit of judgement, not the file: "a half-applied plan is not a meaningful outcome, so
`accept` keeps every file and `reject_round` decides" (`:29`).

### 5c. `idf_component_edit` — the same spine, a different gate

`handle_idf_component_edit` (`src/actors/coordinator.rs:901`) is `modify/code`'s spine with a
component's gate. It reads `root`/`name`/`instruction`, pre-fetches the reference material (§2), builds
`component_edit_request` (§4b) and runs it through `run_code_modify`. What differs is only the gate:
acceptance is the component's own host test rather than the whole application's build. The report names
the reference corpora that answered and whether the chip build ran — because "a run where the facts
answered and the precedents did not is a different situation from one where neither did, and only the
names say which happened" (`:996`).

### 5d. The record is a provenance claim, and it is checkable

A spec is not prose about a component: it is the record of **what part the code is a protocol for, and
which document that protocol came from**. `sen66` shipped citing a neighbour's `device-facts` page, so a
fill that read the spec would have written another sensor's protocol into a driver that compiled and
passed its own host test — nothing in the build could notice, because the code agreed with the record and
the *record* was wrong.

`provenance_problems` (`src/subsystems/project/component_provenance.rs`) is that one rule, and `problems`
is the answer every door reads: the rule, and the rendered `SPIRE.component.yaml` is not part of it. The
kind is the kind the component's own `CMakeLists.txt` states, a device is named by a driver and by nothing
else, every `device-facts` fact is **that part's own** document and one this build ships, and the three
requirement fields are the catalogue row's.

The copy beside a component is the graph's **projection** and never a second record: what the graph asks
of it is `stale_projection` — is this file `render(spec)` — and a file that is not is regenerated rather
than reported. That is the inversion `sd_card` forced: its graph record was the add's early stub (a driver
with no device, citing another part's document) while the copy beside it held the contract a fill had
written, and "which of the two is meant" was a question no read could answer. The file can be read as data
in exactly one place, the one-way import the first store performs
(`component_persist::imported_component_spec`), and nothing promotes it back.

The copy says so on its own face: `render_yaml` opens with `component_spec::RENDERED_MARKER` — `#
generated — do not edit`, and a line naming the memory graph as the record. It is a YAML comment, so
`parse_yaml` skips it, and it is part of the render rather than something the writer adds: a copy
without it is not the file the graph renders, so it is stale in exactly the way a hand edit is.

**Nothing else reads it.** The last read left was `idf_projects::component_provides` — a library's
capability paths, for `library_facts` and the compose prompt — which asked the file only because it held
no store handle; it asks `component_persist::load_component_spec` now, under
`edit_history::library_name`, and `library_facts` takes the graph handle the coordinator resolved from
the root (`component_graph_for`, so the library's own store). The tree still says what a library has and
what each component's kind is; the record says what it provides. A component with no record provides
nothing, and a copy the graph holds no record for is not read — the import stays the one place a copy is
read as data.

| Door | What it covers | Writes |
|---|---|---|
| `every_shipped_component_spec_resolves_to_its_own_part` (`tests/component_spec_tests.rs`) | the shipped `idf/` contracts, on every test run | nothing |
| `make verify-components` (`examples/reconcile_component_specs.rs --verify`) | `stale_projections`: every copy of the library against `render(graph)` over a copy of the store — a stale copy, a copy with no record behind it, a record that cannot be read | nothing |
| `idf_component_audit` | every component of a library, or the one `name` names; each reads as origin `graph`, `implied` or `shipped` | nothing |
| `idf_component_repair` | one correction per call, in the order that loses least: the requirement from the catalogue row, the documents (`ident_of(part).md`, and nothing beside it), the decision a kept fill never landed, then the rendered copy when it is not `render(graph)` | the graph's own record and its projection; refused for a component the graph holds no spec for, and for a record it cannot make followable |

The finding rides **beside** the two reads the Components sheet already makes, rather than only in the
audit's answer: `project/componentStatus` puts the check's sentences on the row
(`problems`, plus `hasProvenanceProblems`/`provenanceSummary` in the UI model) and
`project/componentSpec` puts them in the pane's overview, so a record that cannot be followed is visible
where it is listed and where it is read — a driver naming no device says so in the row, in the check's own
words, without a second call. A shipped component's row and a component nobody has described carry none:
there is no record of this library's to check.

Which **graph** these answer from is chosen by the coordinator, not by the build manager. The record lives
in the library's own store (`<libraryRoot>/.spire/data`), so **every door to it — read and write — goes
through `component_graph_for`**: the history and the audit/repair/backfill reads, and the writes (the fill's
edit history and spec, and a revision through `idf_component_spec`). The store is therefore chosen once, by
the root, rather than by whichever actor answers the call. A record written through one graph and read
through another is a record nobody sees, which is what a chat fill did whenever the library was not also the
open project: the fill landed in the project graph, the audit read the empty library one, and the stage
reported a clean record for a component it had just filled. Both spellings are routed — the dashed names the
sheet sends (`idf-component/audit`, `.../repair`, `.../backfill`, `.../spec`) and the tool names a model asks
for — because the button and the `tools/call` must use one store. The component pane's **Contract** card is one
of those buttons: a person correcting the prose, the invariants, the roles or the device posts `.../spec` and
lands in the library's own store, the same one the card reads, with no model turn in between. They used to be
forwarded to the build manager, which holds only the project graph: with no project open each answered
`GraphDb not initialized` and the buttons did nothing on a library that had simply never been opened.

One record write is not on that list, and it is the one that **mints** a component rather than describing an
existing one: `idf_add_component` seeds the spec from its own arguments while it writes the skeleton, through
the project graph. That seed is harmless wherever it lands. An add whose root is the open project writes to the
store the reads use anyway; an add made while a *different* project is open loses the note, not the contract,
because the same call renders that spec beside the component (`SPIRE.component.yaml`) — which is what
`backfill_component_spec` imports once (`imported_component_spec`) — so the next read or edit in the
library's own store backfills the stated prose, roles and device in full. Leaving it there is deliberate:
the `Stated` decision it records is what makes a fresh component read `stub` rather than `implied`, and
routing the write would mean the coordinator owning the whole add — the skeleton, the manifest line, and
the validation that has to refuse before either.
`an_add_seeded_into_another_graph_costs_a_backfill_and_not_the_prose` is that claim checked: an add into a
library whose record reads use a different graph, then the first read in that store, and the stated prose,
roles and device come back in full from the copy.

The root those calls resolve to also has to be **one** path. A model omits `root` (it is never told a machine
path) and the coordinator then resolves `library_root()`, which canonicalises; a UI read passes the string
`SPIRE_LIBRARY_ROOT` holds, which on macOS may be spelled through `/var` while the real directory is under
`/private/var`. A graph actor keys a store by the path it was handed, so the second spelling's `Initialize`
met the first's one-writer lock, fell back to the project graph, and the read answered `GraphDb not
initialized` about a record the library holds. `component_graph_for` therefore canonicalises once at its door
and takes every comparison and `data_dir` from that result.

Three properties of the repair are the design, not the implementation. It **corrects a record; it does
not mint one** — a component with neither a stored spec nor a rendered copy is `refused`, and the walk
reports that nothing was written, because a "fix the drift" verb behind the smallest word must not be the
largest write in the app. It **refuses rather than half-fixing**: the corrected spec is checked again and
a remaining problem is the refusal, so a `repaired` outcome never means "better, still unfollowable". And
it **preserves the door** the record came through — a `filled` component stays `filled`, a `stub` stays a
`stub` — since a repair is not a new decision.

Filling a library's blanks is a different verb: `idf_component_backfill` writes each component's
retrospective spec from `component_rows`, the one table of what each component's own headers already say
(the same table the `backfill_component_specs` example reads), and only where **neither** the graph nor
the copy beside the component says anything yet. A row whose `components/<name>` directory is absent is
another project's and is skipped; a row that disagrees with the component's own `CMakeLists.txt` is
`refused`, because the manifest decided the skeleton and the table never did.

## 6. Building, flashing, and the loops that repair

### 6a. `idf.py` owns the chip build

`idf_plan` (`src/build/idf.rs:67`) returns `None` for anything that is not an ESP-IDF platform — "what
stops this module claiming a plain CMake project", which must go to `CmakeBuildModule` instead. For an
IDF platform it produces `idf.py build`, with `-DCMAKE_BUILD_TYPE=Release` when the mode is release
(`:72`), in an environment carrying **`IDF_TARGET`** and nothing else (`:78`). No `PATH` surgery and no
SDK variables: "the ESP-IDF environment is what `export.sh` sets... a build that fails because the
environment was never exported fails with IDF's own message, which names it" (`:103`).
`idf_flash_plan` (`:86`) is the same tool over USB — `idf.py -p <port> flash`, with the port optional
because IDF can detect a single attached board and passed through when given, "which is what makes the
operation deterministic on a machine with several devices" (`:84`).

### 6b. The host test is the cheap gate

`cmake` + `ctest`, no board, no chip, no IDF. This is what makes the component loop fast enough to be
worth running on every protocol edit, and it is the same gate `add_component` promises at
`components/<id>/test`.

The configure starts in an **empty** `build/` — `clear_host_build` (`src/build/idf_projects.rs`)
removes it before `cmake -S test -B build`. `--clean-first` empties the object files but not CMake's
cache, and a cache a *different* CMake wrote is not something a configure can repair: a directory
half-rewritten by ESP-IDF's vendored 3.30.2 beside a system 4.x — what a shell that once sourced
`export.sh` leaves behind — dies in the compiler probe (`#include nested too deeply`, a page of
errors, a sub-second failure) before it reads a source file. The gate would report that as a broken
compiler on a tree that is fine, which is the one verdict it must never produce; so it does not try to
tell a good cache from a bad one.

### 6c. The repair loops

When a gate fails, the failure is fed back rather than thrown away. `verify_generated`
(`src/build/verify_spine.rs:107`) drives a bounded loop — each round sees the errors of the attempt
before it, the budget is a ceiling, and the last failure is reported verbatim. That triple is pinned by
a test named for it, `the_budget_is_a_ceiling_and_the_last_failure_is_reported_verbatim` (`:284`). The
prompts are the narrow ones: `compile_fix_prompt` (`src/build/generic_helpers.rs:3151`) for compile
errors, and `warning_fix_prompt` (`:3406`) for the *safe* warnings only (`deadcode.*`, unused values,
self-assignment), with an explicit instruction to preserve side effects — "a 'dead' store to a volatile
or otherwise observable location must not lose its effect" (`:3404`). The proposal path
`propose_warning_fix_for` (`src/actors/coordinator.rs:385`) refuses a rewrite that failed the
structural check, "because the loop applies it unattended" (`:384`). `createProject/RepairFromBuild`
is the same loop reached from a finished build, and it distinguishes what it could not repair: a
diagnostic blamed on a file outside the fill roots is reported by its compiler line, "so the caller can
show a person exactly what has to be theirs" (`:6120`).

### 6d. Where the model is used, end to end

| Step | Role | Validator / gate | Rewrite structure |
|---|---|---|---|
| Design decomposition | Planning | `validate` (6 rules) + a person | JSON spec |
| Application fill | Coding | `idf.py build`, then `VerifyApplication` | JSON step list |
| Component fill | Coding | the component's own host test | whole-file rewrite |
| `modify/code` | Coding | build + host tests (+ target) | whole-file rewrite |
| Compile/warning fix | Coding | rebuild | whole-file rewrite |

The pattern is uniform: **Planning produces data a tool can check against rules; Coding produces files
a compiler can check.** Nothing in between trusts the model's own judgement of its output.

### 6e. The environment is tested, not assumed

`idf_env_check` / `idf_env_fix` (`src/build/idf_env.rs`) are the app's own diagnosis of the machine it
is running on, and they exist because "the environment was never exported" is not always the whole
story. An install can be **present yet unusable**: `export.sh` aborts when `idf_tools.py check` finds a
required tool missing — on this machine the three *debug* tools, `xtensa-esp-elf-gdb`,
`riscv32-esp-elf-gdb` and `openocd-esp32`, none of which a build or a USB flash invokes. That is a
broken environment with a working toolchain, and the distinction is a fact about the machine, not
something a person should have to derive from `idf.py`'s refusal.

`resolve_idf_install` (`:308`) finds the install the way `build/run-with-idf.sh` does — `SPIRE_IDF_EXPORT`,
then `IDF_PATH`, then the newest `<tools>/esp-idf/<version>` — and finds the venv **by listing**, never by
deriving its name: `idf5.5_py3.14_env` is what the installer wrote, and a name that is *found* cannot
drift from a name that is *guessed*. **`export.sh` guesses it**, from the first `python3` on `PATH`
(`detect_python.sh` → `idf_tools.get_python_env_path()`): launched from a bundle that is Apple's 3.9.6,
so it looks for `idf5.5_py3.9_env`, finds nothing, and aborts — on a machine whose `export.sh` works in
every terminal. That is why the doctor hands the activation the **same environment it hands a build**
rather than running `export.sh` bare: bare, `export_sh_works` measured the *launching shell* (`false`
from `open`, `true` from a terminal, for one install) instead of the install. With `IDF_PYTHON_ENV_PATH`
stated, `env -i PATH=/usr/bin:/bin` activates it and `idf.py --version` prints `ESP-IDF v5.5.5-dirty` —
measured by hand, and the live `the_live_environment_is_found_and_tested` reports `export_sh_works: true`
from a bundle-like `env -i PATH=/usr/bin:/bin` as well as from a terminal. `doctor_idf_environment` (`:614`)
then runs `idf.py --version`
through the venv's own python (so no shell and no shim are needed), asks `export.sh` to activate in its
own subshell, and reads **both** tool commands (`:507`, `:546`): `idf_tools.py check`, whose `ERROR:` line
names the required tools it cannot find — the *only* thing that decides `missing`, because the per-tool
blocks cannot: a tool IDF installs only on request and was never installed (`qemu-xtensa`,
`qemu-riscv32`, `install: on_request`) prints exactly the same `no version found in PATH` block as a
missing required one, and `check` itself appends a tool to its not-found list only when the install type
is `always` — the same condition that makes it print the error line. Reading the blocks as "no version
line ⇒ missing" therefore called two optional tools missing on this machine, under the sentence "tools
`export.sh` needs", and handed the repair a download of qemu that fixes nothing. The blocks are still
read, for the second thing they carry: a `PATH` version IDF refuses (`4.3.1: not supported`) is
`unsupported`. And `idf_tools.py export`, which is what `export.sh` itself runs.

**The two disagree, and the disagreement is the whole reason both are read.** `check` accepts a tool
found only in `PATH` — on this machine `openocd-esp32` at `0.12.0` — while `export` demands one
*installed in the tools directory*, says so (`ERROR: tool openocd-esp32 has no installed versions`) and
returns non-zero, at which point `export.sh` gives up. Reading only `check` therefore produced the worst
possible report: an environment called complete whose activation script still failed. This was found by
running the repair against the real install and watching `export_sh_works` stay `false` — which is what
that field is for. `missing` is now the union of the two, so the install list is exactly what activation
needs and nothing more; the tools IDF refuses to take from `PATH` (`cmake` 4.3.1, `ninja` 1.13.2,
`esp-clang` unknown) are reported separately in `unsupported`, since they are why the system copies are
not the ones used rather than a reason to install anything.

`repair_idf_environment` (`:822`) installs **exactly** the tools the doctor named — never a blanket
`install all` — with the same synthesised environment, and then doctors the machine again so the report
carries the before and the after. `IdfEnvReport.success` is deliberately `idf_py_runs` rather than
`missing.is_empty()`: a machine can be perfectly **buildable** and still need the repair to become
*exportable*, and a report that conflated the two would send a person to fix the wrong thing. On this
machine the fix is measured: three debug tools plus `openocd-esp32`, after which a fresh shell that
sources `export.sh` gets a working `idf.py`.

Neither tool needs a model, so neither is intercepted by the coordinator for an LLM leg: they travel
`tools/call` → `ToolRouter` → `BuildManagerActor::call_tool` (`build_manager.rs:3724`) like `build_*`.
The dashed method names `idf-env/check` and `idf-env/fix` (`coordinator.rs:1822`) forward to the same
two handlers, so the RPC surface beside the other `idf-*` verbs is complete.

### 6f. The environment is supplied, when the process has none

§6e answers "is there a working ESP-IDF here?". This one answers the question immediately after it: *the
build is about to run, and the process it runs in has no ESP-IDF in its environment at all* — which is
what a bundle started with `open` has, and the gap `build/run-with-idf.sh` filled by hand, with a comment
that said in as many words that the module "does no PATH surgery on purpose". The module still does not.
The rule became **conditional**, and the conditional is the design.

`spec_from_idf_plan` is the plan and nothing else: `idf.py`, its arguments, `IDF_TARGET`. A plan that
changed with whichever machine read it would have stopped being a plan, so the machine enters at
`spec_from_idf_plan_on_this_machine` — the one function `run_idf_build` and `run_idf_flash` both use,
which keeps a tool call, a module message and a test on a single path. What it is handed comes from
`install_for_build`, and **`None` is the ordinary answer on a developer's machine**: an environment a
person exported is theirs, and replacing it would be this module inventing an install rather than
referencing one.

`None` requires *both* halves of one arrangement, which is what `is_exported_for` tests: the install's own
`IDF_PATH`, **and** its venv already on `PATH`. Both, because they are one thing — `tools/idf.py` is a
script whose shebang is `#!/usr/bin/env python`, so putting the venv first is how `idf.py` reaches the
interpreter that has IDF's packages — and on this machine that is exactly what `export.sh` produces:
`which -a idf.py` is `~/.espressif/esp-idf/v5.5.5/tools/idf.py`, and it runs. An `IDF_PATH` with no venv
arranged is the hand-built environment §6e describes; adding the venv is what it was missing, so that case
is a repair rather than a takeover.

With an install in hand the spec stops depending on how the process was started, in two ways. The
environment is stated — `IDF_PATH`, `IDF_TOOLS_PATH`, the venv, `ESP_ROM_ELF_DIR` and the toolchain
directories on `PATH` — with the plan's own entries **last**, so `IDF_TARGET` stays the platform's fact
rather than the machine's. And `idf.py` is *named*: `<venv>/bin/python <IDF_PATH>/tools/idf.py`. Running it
by name means "whatever `python` means", which is precisely what a bare launch cannot answer, and naming
the pair is also what makes the build run the install the doctor resolved rather than whichever one happens
to be first on this `PATH`. That is `export.sh`'s arrangement made explicit — where `run-with-idf.sh` has to
write a shim *file* to get the same effect, with the difference that a shim can outlive its usefulness and
shadow a fixed install, while an absolute pair of paths cannot.

**Verified by building.** "A chip build works on the environment this module injects" cannot be checked
without the toolchain, so `a_chip_build_runs_on_the_injected_environment` writes a minimal ESP-IDF project
into a temporary directory and builds it for `esp32s3` through the same `BuildSpec` path a build takes, then
asserts the firmware was linked. It is `#[ignore]`d — minutes, and a few hundred megabytes — and it is meant
to be run with **nothing** exported, which is the case it is about:

```sh
env -u IDF_PATH -u IDF_TOOLS_PATH -u IDF_PYTHON_ENV_PATH -u SPIRE_IDF_EXPORT \
    cargo test -p spire-esp32 --lib a_chip_build_runs_on_the_injected_environment \
    -- --ignored --nocapture
```

**Refused before CMake, when the install is merely older than the chip.** `idf.py` never checks
`IDF_TARGET` against its own target list: on v5.5.5 a build for `esp32s31` runs CMake and dies in
`targets.cmake` with `Toolchain file .../tools/cmake/toolchain-esp32s31.cmake not found`, which reads as a
damaged install rather than a version that predates the chip. `refuse_unsupported_target` (`:298`) reads the
install's own `SUPPORTED_TARGETS`/`PREVIEW_TARGETS` (`tools/idf_py_actions/constants.py`, the two lists
`idf.py`'s argparse choice is built from) and refuses by name — the version, the targets the install *does*
build, and `SPIRE_IDF_EXPORT` as the way out. An install whose list cannot be read is never a refusal:
"cannot tell" must not become "no target exists". Both `run_idf_build` and `run_idf_flash` refuse, beside
`refuse_missing_dependencies` and for the same reason — a wrong `REQUIRES` is a manifest mistake CMake
cannot name, and this is a version CMake cannot name.

`build/run-with-idf.sh` remains the way to launch with an environment a person *chose*, and the way to build
or flash by hand in the environment the app will use. It is no longer the only way a chip build can work.

## 7. Where every prompt's context comes from

If you want to know *why a model said something*, this is the table to read. Every row is a source that
is read from disk (or the caller) at prompt-assembly time, never from conversation history.

| Source | Read from | Reaches which prompt | Where it is assembled |
|---|---|---|---|
| The design | the `composition.spire` the caller hands in, or the one the tree already carries | review, scaffold, fill | `src/build/application_spec.rs` (`parse_composition`), `src/build/idf_projects.rs` (`read_application`) |
| The board (chip, BSP, HAL) | the composition's own `board` | scaffold, build | the spec, read back where it is used |
| The six spec rules | `validate` — never prose in a prompt | the parse door, the scaffold gate | `src/build/application_spec.rs` (`validate`) |
| Framework choice/justification | the composition's `framework` and `justification` | scaffold, fill | `src/build/idf_projects.rs` (`framework_block`, `framework_prompt_block`) |
| The design brief | the caller's `description`, read by the Planning model | brief step (`BoardResourceFlowView`) | `src/build/application_spec.rs` (`brief_request`, `brief_application`) |
| The reviewed decomposition | `ApplicationSpec` | application fill | `src/build/idf_projects.rs:973` |
| The components' real headers | `<library>/components/<id>/include/<id>.hpp` | application fill | `src/build/idf_projects.rs:923` |
| The library's `SPIRE.md` | the library root (application) or own root (library) | fill (both), component edit | `src/subsystems/project/project_creation.rs:766`, `src/build/idf_projects.rs:1952` |
| The component's own header | `components/<id>/include/<id>.hpp` | component edit | `src/build/idf_projects.rs:1963` |
| The user's instruction | the caller's `instruction` | component edit | `src/build/idf_projects.rs:1970` |
| The device's own protocol | `device-facts` corpus, queried by **part number** | component edit | `src/actors/coordinator.rs:1032` → `:1229` |
| A comparable driver's structure | `esp-idf-lib` corpus, queried **in prose** | component edit | same |
| The candidate file list | `scope`, filtered by `select_files` | `modify/code` scope turn | `src/build/generic_helpers.rs:3380`, `src/build/modify_code.rs:129` |
| The current file contents | read at plan time, byte-for-byte | `modify/code` rewrite turn, compile/warning fixes | `src/build/generic_helpers.rs:3356`, `:3151`, `:3406` |

Note what is **absent**: there is no chat history, no tool-call transcript and no memory in any of these
prompts. A design or a rewrite is recomputed from facts each time, which is what makes the repair turn
("here is your answer and the exact problems") sufficient on its own.

## 8. One trace, end to end: a PM2.5 meter

*Illustrative but mechanically accurate — each step is the code path named, in the order it runs.*

1. **A person writes the composition.** A `composition.spire` against a library root that
   `declares_library` recognises: the board (`m5stack_core_s3`, chip `esp32s3`), an `actors` framework
   with a sensor actor and a display actor, the wiring between them, a `resources` block declaring the
   display, and a `pm_sensor` driver marked `source: "stub"` because the library does not have it. If the
   person only has words, `createProject/BriefApplication` reads them into a **brief** first —
   capabilities and suggested units, and no board.
2. **Review.** `createProject/ParseComposition` parses the file and `validate` checks the six rules
   exhaustively; anything wrong is refused **by name**, before a tree exists. Nothing is asked of a model,
   and what a person approves is exactly what gets scaffolded.
3. **Approve.** The composition's own board is what the build will target, and the file is the thing to
   edit if any of it is wrong — which is why the review step names it.
4. **Scaffold.** `application_scaffold` writes the four templates plus `composition.spire` — the
   decomposition as the YAML file a person opens — `SPIRE.application.json` beside it, stated from that
   same file, and `main/idf_component.yml` for the design's managed dependencies; all structural except
   `main/main.cpp`, which arrives carrying the **spawns** transcribed from the composition (see *What
   `main/main.cpp` arrives with*). Nothing in the tree was generated by a model that could drift. A
   composition the tree **already** carries is left exactly as it is: the design is read from the file,
   and the `REQUIRES` of `main/CMakeLists.txt` and the record are stated from what it says
   (`idf_projects::design_for_scaffold`). When that file is what decides, the caller's dropped copy is
   **reported** on the scaffold's reply (`ScaffoldSpec.design_warning`) and the wizard shows the
   sentence verbatim: the rule is not silent, because a person who reviews one decomposition and is
   handed a project built from another has been told the wrong thing about their own project.
5. **Stubs.** `idf_apply_design` writes `components/pm_sensor/` as a **driver** stub: a header, the bus
   seam, a fake bus, and `test/` — and reports that the design and the library agreed, or where they
   did not, leaving that to a person.
6. **Fill the component.** `idf_component_edit` is called with the datasheet material as `instruction`.
   The reference seam queries `device-facts` with the part number and `esp-idf-lib` in prose, labels
   each heading by corpus, and drops empty sections. Since the datasheet material was given, the
   protocol is writable; the gate is `components/pm_sensor/test` on the host.
7. **Fill the application.** `createProject/GeneratePlan` builds the prompt from the composition, the
   components' real headers and the framework's idiom — and the composition is stated as *the
   architecture, not advice*. The prompt says the spawns are already written and are not to be moved, so
   `createProject/ExecutePlan` writes the unit classes, their `on_message` bodies, and — under `main/`
   and `components/` — whatever the scaffold could **not** state: a bus whose pins the board's
   catalogue entry does not give. Everything the entry does give is already code, because
   `main/board.hpp` opens that bus on those pins and `main/main.cpp` hands each unit the handle it
   returned.
8. **Verify the composition landed.** `createProject/VerifyApplication` compares the design's framework
   and components against the sources the fill actually wrote — structural, because a fill that ignored
   the design still compiles, and one that rewrote a `scheduler.spawn` line compiles too, until the
   constructor it no longer matches. The design it compares against is **the tree's**, and a copy the
   caller is still holding is used only for a tree that states none (`idf_projects::design_in_force`,
   the same rule the scaffold resolves by, so a pass never reports on a project checked against a design
   it does not have). `createProject/FinalizeManifest` then corrects `main/idf_component.yml` against
   what the sources reach for.
9. **Build.** `idf_plan` produces `idf.py build` with `IDF_TARGET=esp32s3`. If it fails,
   `createProject/RepairFromBuild` runs the bounded fix loop; a diagnostic in a file outside the fill
   roots is reported *as a person's job*.
10. **Amend.** "Log every thirty seconds instead." `modify/code` → the scope turn (a list of paths,
    answered by `llm_text`) → per-file rewrites (`llm_rewrite`) → build + host tests → else
    byte-for-byte rollback, with the result saying whether target tests ran.
11. **Flash.** `idf.py -p <port> flash` with `IDF_TARGET` — the same platform resolution the build used,
    so the two cannot drift.

The near-miss case is the one worth watching: if the part were an SHT20 and only `sht30.md` existed in
`device-facts`, the retrieved *facts* would be empty and only *precedents* would be present. The prompt
then says so explicitly — the model has the structure and not the bytes, and must invent no command word,
register address or checksum. `resources/device-facts/` ships the near-miss pair on purpose so this
behaviour is testable rather than hoped for.

## Where to look

| Question | File |
|---|---|
| Routing, design handler, `plan_rewrites`, RAG seam | `crates/spire-esp32/src/actors/coordinator.rs` |
| Spec type, `validate`, `parse_composition`, `brief_request` | `crates/spire-esp32/src/build/application_spec.rs` |
| Scaffolds, component scope, `component_edit_request`, prompts | `crates/spire-esp32/src/build/idf_projects.rs` |
| `idf.py` build/flash plans | `crates/spire-esp32/src/build/idf.rs` |
| The modify plan, `Verified`, rollback | `crates/spire-esp32/src/build/modify_code.rs` |
| Fix loops | `crates/spire-esp32/src/build/verify_spine.rs` |
| Prompt text helpers | `crates/spire-esp32/src/build/generic_helpers.rs` |
| Fill-plan prompt assembly | `crates/spire-esp32/src/subsystems/project/project_creation.rs` |
| Corpus manifests and facts documents | `crates/spire-esp32/src/actors/rag_bundle.rs`, `resources/device-facts/` |
| Brief repeatability, against the live model | `crates/spire-esp32/tests/brief_repeatability_live_tests.rs` |
| Component-edit tests, incl. the near-miss | `crates/spire-esp32/tests/idf_component_edit_tests.rs` |
| Regenerating one component from its own spec, live | `crates/spire-esp32/examples/regenerate_component.rs` |
| Regenerating **every** editable component (`-- all`), live | same file — one run per component, pass/fail table, exit non-zero on any refusal |

