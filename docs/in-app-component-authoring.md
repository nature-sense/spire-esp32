# In-app component authoring

How "add a driver for the SHT20" becomes a component in the library without Cline writing the
files — and how the sentence that follows it, "now write the code", becomes the *fill*.

The flow has two phases and one shape. **Phase 1 (landed)** is the *create*: the conversation
reaches the component discipline, the model researches and calls `idf_add_component`, and a
skeleton appears in the library. **Phase 2 (designed here)** is the *fill*: the same
conversation continues into `idf_component_edit` and ends when the component's own host test
passes.

Its twins are `docs/in-app-board-authoring.md` and `docs/in-app-application-authoring.md`. A
board captures facts into the platform catalogue, an application design becomes a composition,
and a component becomes code with a test that runs on this machine. All three are the same
shape — one chat-shaped intent, one guidance document, one narrowed tool surface, one artifact
that says the turn is over — which is why they are worth reading together.

## Why this exists

The external workflow this replaces is the one that filled every component in `idf/components`:
read the datasheet, write the header, the source and the host test, build it, run it, report
what could not be confirmed. A person asking for it in the app says one sentence — "add a
driver for the SHT20 over i2c" — and what they expect back is a component they can build
against, not a description of one.

Phase 1 delivers the skeleton and the spec. The sentence that follows — "now write the code" —
is what phase 2 has to catch, because it is the same conversation and it should not have to be
started again.

## Phase 1, landed

| Piece | Where | What it does |
|---|---|---|
| `component/create` intent | `actors/platform_tools.rs` (`component_create_intent`) | Opens the flow on the words a person uses: "create/add/make" × "a component", "a driver", "a library", with and without the article. Empty `handler`, so the router answers `RouteResult::Chat` *and names the intent*. |
| `COMPONENT_CREATE_GUIDANCE` | same file | The discipline: ask before guessing, decide the kind and say why, research the part (device-facts → vendor → registry; one source is a candidate, two a fact), absence is omission, then `idf_add_component` with the fill prose as `description`. |
| `COMPONENT_CREATE_TOOLS` | same file | The narrowed surface: the add, the fill, the research tools. Not `platform/write` — a component turn must not author the platform catalogue. |
| `component_turn` | `actors/coordinator.rs` | `chat_intent == "component/create"` **or** the flow is remembered, which is what keeps the guidance in front of the model for the turns that answer the model's own question. |
| Completion | same file | The flow ends when the add returned its `files` — the artifact, not the prose. |

Two deliberate choices are worth keeping:

- **The patterns are a risk, and the guidance carries the split.** "Add a library" can also
  name a dependency the *project* should use (`main/idf_component.yml`), which this flow must
  not author. A substring cannot tell the two apart, so the guidance does, in its own section.
- **A skeleton is not the component.** The add's result says so in its own fields — `fill`
  names what is still the model's job, `next` names the test that will prove it — and the
  guidance forbids calling it finished.

The proof is a live test: `a_real_model_adds_a_component_to_the_scratch_library`
(`tests/system_flow_tests.rs`, `#[ignore]`) sends the sentence through the shipped router,
guidance, narrowed surface and add, then asserts the artifact — `components/<id>/CMakeLists.txt`
with `set(SPIRE_COMPONENT_KIND library)`, a header, a source, a host test and
`SPIRE.component.yaml` — not the model's prose.

## What the fill already has

The fill is **not** the missing tool. `idf_component_edit` (`actors/coordinator.rs`) is a complete
write path, and the reason the live test stops at the add is that the fill's gate is a host
build, not that the fill is absent:

- **The modify spine** (`build/modify_code.rs::run_code_modify_with_retry`) proposes, applies,
  builds and reverts, up to `COMPONENT_EDIT_MAX_ATTEMPTS` — a ceiling, not a target. A retry is
  re-asked with the compiler's own words, not with the same prompt.
- **The gate is the component's own host test.** A round is kept only if the header, the source
  and the test compile and `ctest` passes; a refused round is rolled back **byte for byte**
  (`files_reverted`), so a failure leaves the tree exactly as it was. The result carries
  `build_output` / `test_output` raw, because a `REQUIRES` mistake names no file.
- **The scope is the tool's, not the model's** (`build/idf_projects.rs::component_scope`): the
  header, the source and the test. The manifest, the bus seam and the fake bus are never in
  scope — a model that edited its own harness could make its own failures disappear — and a
  framework component's scope is empty.
- **The record**: an `EditRecord` per run (instruction, verdict, files changed/reverted, the
  gate's reach), `component_edit_history` to read it back, and a `ComponentSource::Filled`
  decision on success — "the fill wrote the code and it passed the component's own gate".
- **The neighbours**: `component_readiness` refuses to fill a *consumer* against an unfinished
  library component, and `component_status` draws every row (`fill` + the last gate's verdict).

So phase 2 is the conversation that reaches this, and four things stand between the add and it.

## The four gaps

### 1. The flow closes on the add

`component_create_in_progress` is cleared the moment the add returns its `files`. The turn that
follows — the person answering the model's own "want the code as well?" — therefore arrives as
ordinary chat: the **whole** toolbelt (not `COMPONENT_CREATE_TOOLS`), **no**
`COMPONENT_CREATE_GUIDANCE`, and `component_turn == false`.

The same *turn* works, and it is worth being precise about why: the tool loop keeps the tools
and the guidance for every round of one request, so a model that adds and then edits finishes
both inside one turn. What breaks is the **cross-turn** case — exactly the one the flow invites
by ending with a question.

### 2. There is no door for the fill, and a pattern is the wrong door

What follows an add is "now write it", "yes please", "fill it in", "go ahead", "implement the
averaging". None of them contains a noun, and a router that matches substrings would either miss
them (as it does today) or, widened with "write"/"implement", claim ordinary turns that have
nothing to do with a component.

The discriminating fact is not in the words. It is *which component this conversation is about*
— state, not a substring. So the door phase 2 needs is the remembered flow, which means the
flow has to survive the add rather than close on it.

### 3. The navigator could not say "a skeleton, not yet written"

`component_status` decides a row's `Fill` from one thing: the stored spec has a contract.

```rust
Some(spec) if spec.has_contract() => Fill::Filled,
```

The add stores exactly such a spec — `description` is the fill prose the guidance requires — so
a component whose code is still the template reads as **filled** the instant it is created. The
word is doing double duty: `Fill::Filled` documents itself as "a stored spec that says more than
the component's own `CMakeLists.txt`" (contract filled), while `ComponentSource::Filled` means
"the fill wrote the code and it passed the component's own gate" (code filled).

The fix was cheap because the fact was already in hand: `component_status` **loads the record
anyway** (for `freshness`) and never read its `decision.source`. The add decides `Stated`, the
backfill decides `Stub`, a kept edit decides `Filled` — so a fourth row state, `Fill::Stub`,
was one `match` arm away, with no extra graph read and no change to `ComponentSource`.

**Landed** (`component_status.rs`, pinned by `a_just_added_component_reads_as_a_stub`): a spec
with a contract now reads `Filled` only when its record's `decision.source` is `Filled`, and
`Stub` otherwise. The Swift case landed with it, because `.implied` would read "nothing has been
said yet" over a component somebody has just described — and the wire's leniency
(`ui/swift/.../ComponentStatus.swift` decodes an unknown `fill` as `.implied`) is exactly what a
core-first release would have produced.

### 4. The flow remembers a boolean, not a component

`component_create_in_progress` says *that* a create is open. It cannot say which component, so
the next turn's guidance cannot name what it is filling, the completion check cannot tell a kept
fill of *this* component from any other edit, and a sentence about a second component cannot be
told apart from a sentence about the first.

## The shape of phase 2

Replace the boolean with the component it is about:

```rust
/// Where a component create has got to, and what it is about. The name and the root are what the
/// next turn's guidance needs; the stage is what decides which discipline is appended and which
/// artifact ends the flow.
struct ComponentFlow {
    name: String,
    kind: ComponentKind,
    root: PathBuf,
    stage: Stage,
}

enum Stage {
    /// The component does not exist yet: the turn ends on `idf_add_component`'s `files`.
    Adding,
    /// The skeleton exists: the turn ends on a **kept** `idf_component_edit`.
    Filling,
}

component_flow: std::sync::Mutex<Option<ComponentFlow>>,
```

`component_turn` keeps its shape — `chat_intent == "component/create" || component_flow.is_some()`.

### When it opens, moves and closes

| Event | `Adding` | `Filling` |
|---|---|---|
| `component/create` matched | opens | — |
| `idf_add_component` returned `files` | → `Filling` (name, kind, root from the result) | stays |
| add refused: the component already exists | → `Filling` with that name — the guidance already tells the model to say so and offer a fill | stays |
| `idf_component_edit` for this component, `success: true` (`up_to_date` counts) | — | **closes** |
| `idf_component_edit` refused | — | stays — a refused round is rolled back, so the natural next sentence is a retry |
| another named intent claims the turn | closes | closes |
| the person cancels ("cancel", "stop", "never mind", "forget it") | closes | closes |

Two details the table hides:

- **The root comes from the artifact, not from a guess.** The add's result should carry the root
  it wrote into (`root_owned` is already resolved in the `idf_add_component` arm of
  `build_manager.rs`; adding `"root"` to the returned JSON is one line, and a caller that
  omitted `root` — which the guidance tells it to — gets the library the tool really used).
- **Completion is read from the tool call, not the prose.** A fill counts when the round's
  `arguments.name` is the flow's name and the result's `success` is true. The turn's answer is
  appended after the results, so a claim the result contradicts is visible in the same
  transcript.

### What phase 2 does not change

- **No new tool.** `idf_component_edit` is the fill.
- **No new intent pattern.** The state is the door (gap 2).
- **No wider surface.** `COMPONENT_CREATE_TOOLS` already lists `idf_component_edit` for both
  stages; `Filling` narrows nothing further.
- **No bigger budget.** `COMPONENT_CREATE_TOOL_ROUNDS` (32) counts rounds of the agent loop, and
  a fill is **one** round — its retries happen inside the tool.
- **No `src/flows` module.** The flow is four fields and six transitions inside the chat
  fall-through that already reads `capture_in_progress` and `chip_capture_in_progress`. Moving
  it into a module would take the state away from the loop that owns the completion flags.

## The guidance, phase 2

The create guidance's step 3 already tells the model to call `idf_component_edit` when the user
asked for the code, and that is what makes a same-turn add-and-fill work. Phase 2 adds the
section that covers the *next* turn, appended after `COMPONENT_CREATE_GUIDANCE` whenever a
component turn is in flight — always, because a same-turn fill needs it too — with a first line
naming the component when the flow is `Filling`:

> You are filling `rolling_average`, a **library** in `<root>`. It exists as a skeleton; its spec
> says what it should become.

The rules, and why each one is not optional:

1. **A skeleton is not the component.** The add wrote a template; nothing in it computes
   anything. Do not describe it as working, and do not answer "done" for a turn that added
   without filling.
2. **The instruction is the spec's prose.** `SPIRE.component.yaml`'s `description` is the fill
   prose the add was given — what the component should become and the facts it must be written
   from. Restate the component as a whole, not only this turn's delta: on success the edit sets
   `description` to the instruction it was given, so a delta-only sentence narrows the contract
   for every later fill.
3. **The tool's scope is the component's code.** The header, the source and the test. The
   manifest, the bus seam and the fake bus belong to the tool — a hand-written seam is a seam
   nothing checks.
4. **The gate is the host test, and it is not negotiable.** A round is kept only if the three
   files compile and the test passes; a refused round is rolled back byte for byte. A refusal
   therefore means *nothing changed* — say that, and use `build_output` / `test_output` rather
   than a summary of your own.
5. **Report the verdict in its own words** — `verified`, `files_changed`, `files_reverted`,
   `caveats`. "It works" is not one of them, and `verified: HostOnly` means exactly what it says.
6. **A fill that lands may leave something unproved** — a driver's protocol is proved against
   the fake bus, not the part. Name what the test does not cover rather than letting the pass
   imply more than it does.

## Where the instruction comes from

The prose is written once and used three times, which is why phase 2 needs no new place to keep
it:

| Moment | What is written | Who reads it |
|---|---|---|
| The add | `description` = the fill prose (what it should become, and the facts) | the guidance for the next turn; `idf_component_edit`'s prompt |
| A kept fill | `description` = the fill's instruction (the whole component, restated) | every later fill; the row's contract |
| Each decision | a `ComponentRecord` holding that spec | `component_status`'s freshness, the record readers |

The style the prose should follow is `docs/fill-prose-style-guide.md` — the same guide the
hand-written fills in `idf/components` follow, which is what keeps a model-written spec readable
next to a person-written one.

## Tests

Deterministic first, because the state machine is what phase 2 adds and it needs no model:

- `a_component_create_keeps_the_flow_open_after_the_add` — `fake_llm_scripted`: turn 1 is
  "add a library called rolling_average …", scripted to call `idf_add_component`; turn 2 is
  "now write it", which matches no intent. Assert that turn 2's request carries
  `COMPONENT_CREATE_TOOLS` (not the whole belt), the fill guidance, and the flow's name — and
  that its scripted `idf_component_edit` is reachable at all.
- `a_fill_that_passes_the_host_test_ends_the_flow` — the real toolchain the component tests
  already use: add, fill with a real header/source/test, then a third turn that asserts the
  surface is the whole belt again (the flow closed).
- `a_refused_fill_keeps_the_flow_open_and_says_so` — a fill whose test fails: `success: false`,
  a non-empty `files_reverted`, the tree back to the skeleton, and the flow still open.
- `a_just_added_component_reads_as_a_stub` — `component_status.rs`: a tree from `add_component`
  plus a `Stated` decision is `Fill::Stub`; the same spec decided `Filled` is `Fill::Filled`;
  no contract is `Implied`; no kind is `NoKind`.

Then the live counterpart, as a **second turn** on the existing one:
`a_real_model_adds_a_component_to_the_scratch_library` already asserts the add's artifact; the
fill test adds "now write the code" and asserts the artifact again — `src/rolling_average.cpp`
is no longer the template, the spec's prose still describes the window, and the host test the
component shipped with passes. Gates stay as they are (`#[ignore]`, a `deepseek.api_key`, a
furnished `SPIRE_LIBRARY_ROOT`), and the fixture is enough for the gate: the template's
`test/CMakeLists.txt` is a standalone CMake project, so the component's own test builds inside
the scratch library with nothing else configured.

## Limits, stated rather than hidden

- **A fresh "fill in the sht20 driver" opens nothing.** It matches no pattern, so it is ordinary
  chat: `idf_component_edit` is on the belt, but the discipline is not. Opening the flow on a
  noun would need a lookup of an existing component from a substring, which is a different door
  and a different design.
- **A component the flow did not create is never "its" component.** If a turn edits something
  else, the flow stays where it was; the edit's own gate is the authority on that other
  component, and the flow's name is what the next turn is measured against.
- **A create flow that never fills stays open.** It is closed by another named intent and by the
  cancel words above, not by a timer. The residual risk is a narrowed surface for a conversation
  that has moved on; the surface still holds the research tools, so a follow-up question is
  answerable.

## Risks

1. **The state is the door, so a wrong state is a wrong turn.** A flow that survives the add can
   claim a turn the person meant as something else. Mitigation: close on another named intent
   and on cancel words, and make the guidance's first rule "if the person has moved on, say so
   and stop" rather than filling anyway.
2. **`Fill::Stub` is user-visible.** Swift decodes an unknown value as `.implied`, so a core-first
   release reads "nothing has been said yet" over a described component — conservative, but
   wrong. Land the row change and the Swift case together, and pin both with
   `a_just_added_component_reads_as_a_stub` plus the Swift fixture.
3. **A model can claim a fill without one.** The completion flag is read from the tool result;
   the guidance says report the verdict in the tool's words; and the transcript keeps the result
   beside the claim, which is what the phase-1 design relied on for a capture too.
4. **`description` is overwritten by each kept fill.** The record keeps the prior spec, so nothing
   is lost, but the field is "the last instruction", not "the best summary". Rule 2 above is the
   mitigation; an append-only prose log would be a different design and is not needed to close
   the flow.

## Effort order

1. **The row's fourth state.** *(landed)* `Fill::Stub`, decided from the `decision.source` the status
   read already loads; the Swift case; the deterministic status test. Small, no model, and it fixes a
   lie a person can see today.
2. **The flow's state.** `ComponentFlow` + `Stage` in place of the boolean, `"root"` in the add's
   result, the transition to `Filling` on the add (and on the already-exists refusal), the
   closing rules, and `COMPONENT_FILL_GUIDANCE` with its naming first line.
3. **The deterministic flow tests** above — keep-open, refused-fill-keeps-open, closes-on-kept-fill.
4. **The live second turn**, extending the scratch-library test rather than adding a second
   furnishing fixture.

Nothing here needs a new tool, a new intent, or a bigger tool budget: the fill was built before
the conversation that reaches it, which is exactly why the work left is conversation-shaped.
