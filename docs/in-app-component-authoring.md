# In-app component authoring

How "add a driver for the SHT20" becomes a component in the library without Cline writing the
files — and how the sentence that follows it, "now write the code", becomes the *fill*.

The flow has three stages and one structure. **Phase 1 (landed)** is the *create*: the conversation
reaches the component discipline, the model researches and calls `idf_add_component`, and a
skeleton appears in the library. **Phase 2 (landed)** is the *fill*: the same conversation
continues into `idf_component_edit` and ends when the component's own host test passes. **Phase 3
(landed)** is the *audit*: the gate proved the code, and `idf_component_audit` answers the other
question — whether the record the fill left can be followed.

Its twins are `docs/in-app-board-authoring.md` and `docs/in-app-application-authoring.md`. A
board captures facts into the platform catalogue, an application design becomes a composition,
and a component becomes code with a test that runs on this machine. All three are the same
structure — one chat-structured intent, one guidance document, one narrowed tool surface, one artifact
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
| `COMPONENT_CREATE_TOOLS` | same file | The narrowed surface: the add, the contract revision, the fill, the record's audit and repair, and the research tools. Not `platform/write` — a component turn must not author the platform catalogue. |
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
`SPIRE.component.yaml` — not the model's prose. Since phase 2 landed the same test takes a second
turn, `"yes please, write the code"` (see below), and asserts the fill.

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

**Landed**: the flow is a `ComponentFlow` (`Adding` → `Filling`) that survives the add, so the turn
that answers the question still arrives as the component flow.

### 2. There is no door for the fill, and a pattern is the wrong door

What follows an add is "now write it", "yes please", "fill it in", "go ahead", "implement the
averaging". None of them contains a noun, and a router that matches substrings would either miss
them (as it does today) or, widened with "write"/"implement", claim ordinary turns that have
nothing to do with a component.

The discriminating fact is not in the words. It is *which component this conversation is about*
— state, not a substring. So the door phase 2 needs is the remembered flow, which means the
flow has to survive the add rather than close on it.

**Landed** as an arrangement, not a new pattern: no `component/create` pattern was added, and the
`component_turn` gate is unchanged in structure.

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

**Landed**: the boolean is gone; `component_flow` holds the add's `component`, `kind` and `root`,
and the transition is one pure function the tests can drive without a model.

## The structure of phase 2

Replace the boolean with the component it is about:

```rust
/// Where a component create has got to, and what it is about. The identity is the add's own, and it
/// is what the next turn's guidance needs; the stage decides which discipline is appended and which
/// artifact ends the flow.
pub enum ComponentFlow {
    /// No skeleton yet: the turn ends on `idf_add_component`'s `files`.
    Adding,
    /// The skeleton exists: the turn ends on a **kept** `idf_component_edit`.
    Filling { name: String, kind: String, root: String },
}

component_flow: Option<ComponentFlow>,
```

`component_turn` keeps its structure — `chat_intent == "component/create" || component_flow.is_some()`.

The stages are an enum with data rather than one struct with a stage field, because `Adding` has no
component to name yet: a struct would carry three empty strings and invite a reader to believe them.

### When it opens, moves and closes

| Event | `Adding` | `Filling` | `Auditing` |
|---|---|---|---|
| `component/create` matched | opens (or re-opens, discarding an older flow's identity) | — | — |
| `idf_add_component` returned `files` | → `Filling` (name, kind, root from the result) | stays | stays |
| add refused (the component already exists, or anything else) | stays — the create guidance already answers a refusal, and a fill of that component closes the flow instead | stays | stays |
| `idf_component_edit` for this component, `success: true` (`up_to_date` counts) | **closes** (the already-exists path: the edit names no library to audit) | → `Auditing` (the identity the add reported is carried over) | stays |
| `idf_component_edit` for another component, or a refusal | stays | stays — a refused round is rolled back, so the natural next sentence is a retry | stays |
| `idf_component_audit` for this component, `problems: []` | — | — | **closes** (a followable record is the end) |
| `idf_component_audit` for this component, one or more `problems` | — | — | stays — the correction is reachable only from here |
| `idf_component_audit` that does not name this component, or an `error` | — | — | stays — not evidence |
| `idf_component_repair` for this component, `outcome: "repaired"` / `"clean"` | — | — | **closes** |
| `idf_component_repair` for this component, `outcome: "refused"` | — | — | stays — the reason is what the next sentence answers |
| another named intent claims the turn | closes | closes | closes |
| the person cancels ("cancel", "never mind", "forget it") | closes | closes | closes |

The transition is one pure function, `component_flow_after(flow, round_results) -> (flow, kept_fill)`,
called **per tool round** — so an add in round one and a kept fill in round two both land inside one
turn, which is the same-turn case that already worked and must keep working. `kept_fill` is what the
reply reports as `components_changed`, for the same reason a create does; a repair that actually
wrote (`repaired > 0`) is reported the same way, because it rewrites what a row's `problems` are read
from. A **clean** audit writes nothing and deliberately does not set the flag.

Two details the table hides:

- **The root comes from the artifact, not from a guess.** The add's result carries the root it wrote
  into (`root_owned` is already resolved in the `idf_add_component` arm of `build_manager.rs`), and
  the identity is read from the **result** rather than the call's arguments: a caller that omitted
  `root` — which the guidance tells it to — still gets the library the tool really used. An add whose
  result names no component leaves the flow in `Adding` rather than guessing.
- **Completion is read from the tool result, not the prose.** `idf_component_edit` reports the
  `component` its verdict is about, so a kept fill of *this* component closes the flow and a kept
  fill of another component does not. The turn's answer is appended after the results, so a claim the
  result contradicts is visible in the same transcript.
- **An audit answer is read per component, not in aggregate.** `audit_answer`'s top-level `problems`
  is a **count** across everything it looked at, so closing on `problems == 0` would end this flow on
  somebody else's finding and keep it open on a total that says nothing about this component. The
  transition finds the entry under `components` that names this component — by **ident**, because
  that is how the provenance answers name one (`SHT-20` → `sht_20`) — and reads *its* `problems`.

### What phase 2 does not change

- **The fill is still `idf_component_edit`.** The contract — the prose, the invariants, the roles and
  the device — is what an add states. When a fill shows the contract is wrong, `idf_component_spec`
  revises those fields (never the kind or the name, which the tree owns), and the fill resumes
  against the corrected contract. The edit still writes the code only.
- **No new intent pattern.** The state is the door (gap 2).
- **No wider surface.** `COMPONENT_CREATE_TOOLS` lists the add, the spec revision and the fill for
  both stages. Phase 3 widens it by `idf_component_audit` and `idf_component_repair` — the flow's own
  end — and by nothing else; `Filling` narrows nothing further.
- **No bigger budget.** `COMPONENT_CREATE_TOOL_ROUNDS` (32) counts rounds of the agent loop, and
  a fill is **one** round — its retries happen inside the tool.
- **No `src/flows` module.** The flow is two stages and one transition function inside the chat
  fall-through that already reads `capture_in_progress` and `chip_capture_in_progress`. Moving
  it into a module would take the state away from the loop that owns the completion flags.

## The guidance, phase 2

The create guidance's step 3 already tells the model to call `idf_component_edit` when the user
asked for the code, and that is what makes a same-turn add-and-fill work. Phase 2 adds
`COMPONENT_FILL_GUIDANCE`, which `Filling` appends **in place of** `COMPONENT_CREATE_GUIDANCE` — not
after it. The create section's first job is deciding what to build, and by `Filling` that has been
decided and written down; leaving it in place would put "ask whether it is a driver or a library" in
front of a component that already says which it is. What carries over instead is the flow's own
identity, stated in the first line by `component_fill_guidance(name, kind, root)`:

> ## Filling `rolling_average`
>
> You are filling `rolling_average`, a **library** component in the component library at `<root>`.
> It exists as a skeleton the add wrote; its spec says what it should become, and its code is what is
> missing.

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
7. **If the person has moved on, say so and stop.** The state is the door, so a flow that survives
   the add can claim a turn the person meant as something else; this rule is the mitigation for
   that risk, and the cancel words and named intents in the table above are the mechanical half.

## The audit stage (phase 3)

A kept fill is the **gate's** answer, and the gate is the host test: the files compile and the
component's own test passes. It says nothing about the **record** — the spec the graph holds, the kind
the manifest states, the device, the documents its facts stand on. That second question already has one
answer, `component_provenance::problems`, and three doors read it: the navigator row, the component
pane, and `idf_component_audit`. The rendered `SPIRE.component.yaml` beside the component is not among
them: it is the projection of the record (`render_yaml` of it, headed `generated — do not edit`), and a
copy that is not that exact file is stale — regenerated over, not a finding about the record.

So the stage exists and the rule does not move into the chat. The guidance
(`COMPONENT_AUDIT_GUIDANCE`, appended in place of the fill section by `component_audit_guidance`)
tells the model to call the audit with the component's name and to **quote** the `problems` it
returns — no added findings, no softened ones, no verdict of its own — then to offer
`idf_component_repair` for the corrections that are computable (the part's own `device-facts` document;
the record the tree already states; the decision a kept fill never landed) and to quote a refusal's
`reason` rather than inventing a document. The answer names which correction ran (`repair`), because
"repaired" is four different statements about what the graph now holds. That is the same arrangement the
fill has: the tool decides, the chat reports, and the row the person is looking at cannot disagree with
the sentence in the transcript.

What the audit cannot do is **write the record**, and two of its findings are questions only the
person can answer: prose that cannot be followed, and a device the component states but does not
match. Neither is a model's to invent — so the component pane carries a **Contract** card that posts
`idf-component/spec` directly: the same fields the tool takes, seeded from the record, validated by
the same code, and landing in the library's own store. It spends no turn, and it is the one path by
which a finding can be fixed without a conversation about it.

Two mechanics make it a *sequence* rather than a hope:

- **The step is stated when it becomes due.** A turn's guidance is chosen before its first model call,
  so the turn that fills carries the fill section and cannot carry the audit's. When a round's results
  move the flow to `Auditing`, the coordinator appends one user-role line to the transcript — "the
  fill of `X` was kept; call `idf_component_audit` with `name` `X` and report what it answers" —
  beside the tool result that caused it. It says which call comes next; it does not say what the
  answer will be.
- **An answer that skips it is asked once more.** If the model answers without calling the audit, the
  loop does not accept that as the end of the turn: it clears the flag and continues, once. A second
  answer is accepted, so a model that will not call the audit cannot hold the turn open — and the
  flow stays in `Auditing`, with the guidance in front of the next turn.

`idf_component_audit`, `idf_component_repair` and `idf_component_spec` are also **coordinator** tools
(`is_coordinator_tool`), not registry ones: which store a record lives in depends on the root (the
library's own store for a library, the project graph for an application's components), and the
registry's build-manager handler holds only the latter. Routed the other way, an audit of the library
component the flow just filled would answer `GraphDb not initialized` with no project open — the same
bug the Components sheet's buttons had, reached from the chat side.

The revision is in that list although it is not a *check*: it **writes** the record the stage reads, and
a revision written to one store that the audit reads from another is a revision nobody sees. The fill's
own writes take the same door — `idf_component_edit` resolves `component_graph_for` once and records its
history and its spec through it — so the fill the stage audits is the fill the library holds. That is the
fix this stage needed rather than a new rule: the fill used to write through the project graph while the
audit read the library one, so a turn could fill a component, audit it, and be told the record was clean
because the audit was reading an empty store. `the_components_library_reads_its_own_store_before_any_project_is_opened`
revises `sps30` by tool name with no `root` and reads the change back through `project/componentSpec` and
`idf_component_audit`.

The add's own seed is the one record write outside that door, and it stays there on purpose:
`idf_add_component` renders the spec it was given beside the skeleton in the same call, and the backfill
imports that copy once (`imported_component_spec`), so a seed stored in the wrong graph costs one backfill
and not the prose. Its record is not decoration either — the `Stated` decision is what makes a just-added component read
`stub` rather than implied from nothing.

That route has one trap of its own, which the flow found: the model sends **no `root`** (it is never
told a machine path), so the audit resolves the library's path itself, while a read from the UI passes
the one it was configured with — two spellings of the same directory on a machine where the temporary
or library root is behind a symlink. `component_graph_for` keys a store by the path it is handed, so
the second spelling's `Initialize` met the one-writer lock, fell back to the project graph, and the
audit answered `GraphDb not initialized` about a record the library does hold. It now canonicalises
once, at its door, and every comparison and path below comes from that result;
`the_components_library_reads_its_own_store_before_any_project_is_opened` asks for the audit under
its tool name with no `root` to keep it that way.

### What the stage deliberately does not do

- **It does not re-check the code.** The gate already did, on every round of the fill.
- **It does not write prose.** A record whose *description* is wrong is `idf_component_spec`'s
  business, and the person's: the audit says what cannot be followed, and the repair fixes only what
  the corpus can compute. The person's door is the component pane's **Contract** card, which posts the
  same `idf-component/spec` the tool does — the audit's sentence can be answered by someone who can
  read it, without a turn spent asking a model to change a contract a fill only reads.
- **It does not run on a component the flow did not fill.** The already-exists path (`Adding` + a kept
  edit) closes: the edit's result names the component but not the library it resolved, and an audit
  asked about a guessed root reads the wrong store.

## Where the instruction comes from

The prose is written once and used three times, which is why phase 2 needs no new place to keep
it:

| Moment | What is written | Who reads it |
|---|---|---|
| The add | `description` = the fill prose (what it should become, and the facts) | the guidance for the next turn; `idf_component_edit`'s prompt |
| A revision | `description` / `invariants` / `roles` / device = what the person restated | `idf_component_spec` — the same fields, validated as the add validated them, re-decided under the door the spec already came through |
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
- `component_spec_tool_tests.rs` — `idf_component_spec` against the real `BuildManagerActor` and a
  real graph: a revision replaces the stated fields and keeps the device, the rendered
  `SPIRE.component.yaml` changes with it; a revision of a `Filled` component stays `Filled` (revising
  the prose is not un-filling it); an unknown role is refused and the stored spec is untouched; and the
  add's own seed, landing in a graph the library's reads do not use, costs one backfill and not the
  prose — the sentence the stage's rule leaves out of scope, checked.

Phase 3 adds the audit's own table, one case per row of it:

- `a_kept_fill_moves_the_flow_to_auditing_and_a_refused_one_does_not` — the fill hands the flow to the
  audit instead of closing it, `up_to_date` counts, and a refusal changes nothing.
- `a_clean_audit_ends_the_flow_and_a_finding_keeps_it` — the two audit endings, read from the entry
  that names the component.
- `an_audit_is_only_evidence_for_the_component_it_names` — an audit of the whole library, an answer
  that never mentions this component, and an `error` all leave the flow where it was: the top-level
  `problems` is a count and never the evidence.
- `the_audits_identity_is_the_ident_the_tree_uses` — `SHT-20` and `sht_20` are one component.
- `a_repair_ends_the_flow_unless_it_refuses` — `repaired` and `clean` close, `refused` does not.
- `the_audit_guidance_names_the_component_and_leaves_the_verdict_to_the_tool` — the section names the
  component and points at the tool for the findings, which is the invariant this stage exists to keep.
- `the_components_library_reads_its_own_store_before_any_project_is_opened` — the routing half: the
  audit and the repair are asked for under their **tool names** with no `root` and no project open, and
  the library's own finding comes back. It also holds the single-store rule: the path a model's call
  resolves and the path a UI read passes are one directory spelled two ways, and the door canonicalises
  once so the second `Initialize` cannot fall back to the project graph.
- `ComponentSpecRevisionTests.swift` (Swift) — the pane's card against a scripted backend: the call is
  the `.../spec` door and carries **none** of `part`/`bus`/`address` when no device was stated (a key
  sent as null would clear one); a driver's device is sent as all three, empty part included, so "no
  device" survives the trip; the card's text splits one-per-line and one-per-comma with the empty
  entries dropped; and a refusal surfaces the core's sentence while still moving `componentStatusTick`,
  because a refused revision can have backfilled the record it began by reading. A fifth pins the
  bus: the segments are the three names plus the record's own word, since the core accepts any
  non-empty bus word and the shipped `sd_card` is a driver on `sdmmc` — a selection matching no tag
  would draw no segment at all, hiding the bus the record states.

The audit stage has no live turn of its own, and that is deliberate: reaching `Auditing` needs a
**kept** fill, and a scripted model cannot produce one — the script would have to be a solved
exercise that compiles and passes the component's own test. So the stage is asserted where it is
decided (the transition table above) and where it is routed (the routing test), which are the two
halves a live run would exercise, each against the real thing rather than a fixture's idea of it.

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
   and on cancel words, and make the guidance say "if the person has moved on, say so and stop"
   rather than filling anyway (rule 7 above).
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
2. **The flow's state.** *(landed)* `ComponentFlow` in place of the boolean, `"root"` in the add's
   result and `"component"` in the edit's, the transition table above as one pure function, and
   `COMPONENT_FILL_GUIDANCE` with its naming first line.
3. **The deterministic flow tests.** *(landed)* The transition table as unit tests (add → filling,
   refused fill keeps the flow open, closes on a kept fill, an edit of another component does not
   close it), plus the cross-turn case end to end: a real add into a scratch library, then a turn
   whose prompt names nothing and whose request body carries the fill section naming the component.
   A second test takes the cancel words and shows the next turn back on the whole toolbelt.
4. **The live second turn.** *(landed)* The scratch-library test takes the turn phase 2 exists for —
   `"yes please, write the code"`, which names nothing — and asserts the completion fact the flow
   reads (`components_changed: true`, i.e. a kept `idf_component_edit`), that the header or source is
   no longer the template, and that `idf_component_history` holds the record. Against
   `deepseek-chat` the whole run is about half a minute: the add in turn one, a filled
   `RollingAverage` with its host test passing in turn two.
5. **The audit stage.** *(landed)* `ComponentFlow::Auditing`, the three transitions that enter and
   leave it, `idf_component_audit` / `idf_component_repair` / `idf_component_spec` on
   `COMPONENT_CREATE_TOOLS` **and** on the coordinator's own dispatch (`is_coordinator_tool`, so the
   record is read **and written** in the library's store rather than the project graph),
   `COMPONENT_AUDIT_GUIDANCE` with its naming first line, the step stated in the transcript when a fill
   lands, and one re-ask if the model answers without it.

Nothing here needs a new intent or a bigger tool budget, and the one tool it does need — revising the
contract after the add — is `idf_component_spec`, beside the fill rather than instead of it: the fill
was built before the conversation that reaches it, which is exactly why the work left is
conversation-structured. The pane's **Contract** card is that tool with no conversation in front of it
(`SpireBridge.reviseComponentSpec`), which is what keeps a wrong word in a spec from costing a turn —
and from being a model's to guess at: the card opens on what the record says, so the words being
revised are the words being read. It sends **every field it shows** rather than a diff, because a
re-statement is itself an action — it is what turns a spec the tree merely implies into one stated
here — so the answer says the contract was *recorded*, not that it changed. A driver's device is the
same structure one field down: the bus segments are the three names plus the record's own word, because
the core takes any non-empty bus word and the shipped `sd_card` sits on `sdmmc` — a picker with no
segment selected would hide the bus the record states and invite a click that rewrites it. Emptying
is the inverse of stating: the decision is not rewritten, but a spec with no words in any of the five
fields is `has_contract` false, and `component_status` reads that as `Implied` whatever the record's
`Fill` still says — which is what the prose box's own note tells the person before they save.
