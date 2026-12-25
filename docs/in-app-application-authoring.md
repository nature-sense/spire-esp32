# In-app application authoring

How to move *"describe an application and let Spire write its design"* from *Cline talking a
`composition.spire` into existence externally* into *spire-esp32 doing it itself*.

This is one of a set of three. `docs/in-app-board-authoring.md` makes Spire able to **produce a
board**; this one makes it able to **produce the design a board is built from**; and
`docs/in-app-component-authoring.md` makes it able to **produce a component** — the code an
application's design names, with a test that runs on this machine. The board and the design meet at
one place — the board's facts — which is why they are worth reading together.

<!--
  Every claim about the tree as it stands resolves under `crates/spire-esp32/` (and, where a screen is
  named, `ui/swift/Sources/SpireUI/`), so the note can be checked against the code and corrected in the
  same commit as the code it describes. "Gap" means the absence was searched for — the door *and* its
  caller — rather than assumed.
-->

## Why this exists

Today the application-design workflow is external:

1. Cline talks the design through with a person: what it does, what it senses and acts on, how it
   behaves over time, what happens when something is missing.
2. Cline resolves it against one board's actual hardware — its devices, its pins, its companions, the
   library's own `library_hints` — and decides what the board *cannot* do as much as what it can.
3. Cline writes `composition.spire` and iterates it against the refusals
   `design_that_holds_together` gives: a misnamed resource kind, an id that collides, a message id that
   normalises badly.
4. Only then does Spire consume the file: an ESP-IDF application is created as a **skeleton** — name, place
   and library, the same form every other row uses — and `ApplicationDesignCard`, the pane that owns the
   tree, opens a `composition.spire`, holds it to `createProject/ParseComposition` (the same rules a tree's
   own file is held to), and runs *scaffold in detail*: apply → scaffold → fill → verify → finalize → build
   over that root.

   Since 2026-11 the pane can also *make* the file, so steps 1–3 no longer have to happen elsewhere: its
   describe step asks for the board and a sentence and opens the assistant **in the pane**, and the
   assistant calls the same `ComposeApplication` door — which writes `composition.spire` into the tree
   being designed. See *What is built now*.

Steps 1–3 are the whole design, and they all happen outside Spire. Spire's own design story starts at
step 4 — it *consumes* a design and cannot yet *make* one.

## Feasibility verdict

**Mostly present; the generative middle is missing.**

*(As written — the middle has since been built: see "What is built now" below. There is no gap still
open in it, and Gap 4, the brief's `decided` structure promoted into `messages:`, is closed: a brief now
states a message's fields in `contracts`, and the compose leg carries them into the decomposition.)*

Everything deterministic already exists and is in use: the brief (a validated, six-point LLM pass), the
board catalogue and capability vocabulary, `parse_composition` + `design_that_holds_together`, and the
scaffold/fill/verify chain. What is absent is narrow and specific — **one prompt** (the board's facts)
and **one loop** (ask for a composition, validate it, repair it against the refusals) — plus the screen
that would let a person drive them.

Both missing primitives are already proven **elsewhere in the tree**, which is what makes this cheap:
`brief_application` is exactly "LLM → parse → validate → repair, bounded"; `spec_gen::emit_valid_spec`
is exactly "LLM → parse → validate → repair with the concrete violations, bounded". Neither is aimed at
a composition.

## Mapping the Cline workflow onto Spire

| Cline step (today) | Spire equivalent | Status |
|---|---|---|
| "here is what it should do" → structured reading | `createProject/BriefApplication` → `brief_application`: six fixed points, `said`/`decided`, repair ×3 | Exists — `ComposeApplication` reads it from the card's conversation |
| "what does it need" → capability paths | `capability_vocabulary::is_known_path`, `unknown_names` (a misspelling is refused, not accepted) | Exists |
| "which board" → the catalogue and what it can really do | `~/.spire/spire-esp32/{boards,chips}/*.yaml`, `capabilities::resolved_profile` | Exists; no `brief.requires` → board ranking |
| "is the design legal" | `createProject/ParseComposition` → `parse_composition` + `idf_projects::design_that_holds_together` | Exists |
| "write it, then fix what it refuses" | `spec_gen::emit_valid_spec` + `build_repair_prompt` | Pattern exists, aimed at `AppSpec` only |
| describe → `composition.spire` | `createProject/ComposeApplication` → `compose_application` (brief + board's facts → `parse_spec` → `validate` → repair) | Exists — reachable from chat, and from the card's inline conversation |
| the board's real devices/pins/companions in front of the designer | `board_compat::BoardFacts::design_block` in the compose prompt | Exists |
| the structure of a message, decided once | `DesignBrief.contracts` (a `message` + `MessageField`s) → `promote_contracts` → `messages[].fields` | Exists — the brief's decision is carried into the file, not retyped in the fill |
| edit → validate → edit, in one place | `CompositionViewer` (editor) → `createProject/ParseComposition` after every pause, `createProject/SaveComposition` to write | Exists — the panel edits, refuses beside the box, and saves only what holds |
| generate the tree from the reviewed design | `createProject/Scaffold`/`Fill`/`VerifyApplication`, `design_for_scaffold` | Exists |

The reason the loop was external is **not** missing tools. It was that no door took *a brief and a
board* and returned *a composition*, and the one door that would start that conversation — the brief —
had no room behind it. Both halves now exist, and the one place that drives them without a person
typing tool names is `ApplicationDesignCard`.


## What already exists

- **The brief** — `createProject/BriefApplication` (`coordinator.rs`, dispatched beside
  `createProject/GenerateSpec`) → `brief_application` in `build/application_spec.rs`. Its prompt is
  `brief_request`, built from the six `BRIEF_POINTS`, and its three-attempt repair loop is
  `MAX_DESIGN_ATTEMPTS`. `parse_brief` and `validate_brief` are what a bad answer is held to. The
  brief is **deliberately board-agnostic** — it "stops exactly where the board step begins" — so it
  names capabilities and units, never a driver, a resource or an edge.
- **The bridge door** — `SpireBridge.briefApplication(description:)` in
  `ui/swift/Sources/SpireUI/Bridge/SpireBridge.swift` decodes the brief and its doc comment says it is
  "the brief the board and actor steps are built from". **Nothing calls it.** It is a door with no room
  behind it, and that is Gap 0 below.
- **Capability vocabulary** — `src/capability_vocabulary.rs::is_known_path` (a brief's `requires` is
  checked against it before the caller ever sees it) and `unknown_names` (the catalogue's own check).
- **Board facts** — `~/.spire/spire-esp32/chips/*.yaml` and `boards/*.yaml`, each board carrying
  `realized`, `devices`, `pins`, `companions`, `library_hints`; `src/capabilities.rs::resolved_profile`
  answers what a board can actually do, through which companion.
- **The validator** — `createProject/ParseComposition` → `build/application_spec.rs::parse_composition`
  → `build/idf_projects.rs::design_that_holds_together`. This is the rule list the loop above must be
  repaired against, and it is the same one a tree's own file is read with.
- **The design a scaffold uses** — `createProject/Scaffold`, `createProject/Fill`,
  `createProject/VerifyApplication`, and `idf_projects::design_for_scaffold`, which owns the rule that a
  tree carrying a composition decides and a caller's copy does not override it.
- **The fill's prompt machinery** — `framework_prompt_block`, `composition_block`, `component_apis`,
  `library_hints`, `library_facts`. All of them are **fill-time** blocks: they tell the model how to
  *write* a design that has already been reviewed. None of them describes the board a design is being
  chosen *for* — the catalogue's `devices`, `pins` and `companions` reach the tree through the scaffold
  (the BSP dependency, the structural `main/` facts), never through a prompt — which is why there is no
  block for a compose step to render today.
- **`main/main.cpp`, and when it is the fill's** — `application_main` transcribes every `spawn`, its
  arguments and the board seam from the design, and `application_scaffold_with_answers` marks the file
  **structural** (so the fill's guard refuses to write it) exactly when the scaffold finished it: the
  wiring was written, `board_facts_block` left no unanswered-bus `TODO`, no unit reaches a driver the fill
  still has to write (`unit_unheld_devices`), no unit sleeps (a timed unit's ticker is `main/`'s), and no
  resource is a part of the board (`via: board`, whose BSP setup is `main/`'s). A `ramen` chain, a `stub`
  driver, a sleeping unit, a board part or a bus the board does not answer keeps the file writable — those
  are the only cases a fill may change it — and `reconcile_filled_with_scaffold` is the backstop there: a
  swapped constructor argument is put back in the scaffold's order, and an argument the fill **dropped
  while still declaring it** (the handle `board::open_…()` returned, the peer a `spawn` returned) is put
  back where the scaffold passed it. A dropped argument whose name the fill removed too is left alone and
  reported by `spawn_argument_gaps` — putting it back would name something the file no longer has.
- **The repair pattern, proven** — `subsystems/project/spec_gen.rs::emit_valid_spec`: LLM → parse →
  `validate` → `build_repair_prompt` carrying the concrete violations → repeat, bounded. The generic
  `createProject/GenerateSpec` door runs this path (`ProjectCreationMessage::GenerateAppSpec`), aimed at
  the SwiftUI/Rust `AppSpec` — a different artifact from `composition.spire`, but the same structure of
  loop this workflow needs.
- **The design panel, and the write it saves with** — `project/applicationDesign` → `CompositionViewer`,
  which shows the design and the composition as **the file holds it** (its own bytes, comments and all;
  a re-render only for a tree that keeps its design in `SPIRE.application.json`). `ParseComposition` is
  the check it re-runs as a person types, and `createProject/SaveComposition` →
  `idf_projects::save_composition` is the write: the same parser and the same six rules, **before** the
  file is touched, then the record follows the file. A save therefore lands either a design that holds
  together or nothing at all.

## What needs building (effort order)

**Gap 0 — the brief's screen.** `briefApplication` is wired into the bridge and called by nothing;
`DesignBrief` appears in no view. The cheapest real win is not new machinery at all: a description
field in `CreateProjectSheet` that calls the door and renders the six points and the capability badges.
The door is already correct; the screen is missing.

**Built, and in the other pane.** The description field is *not* in `CreateProjectSheet`, and the
reason is the skeleton decision: a design written before the tree existed belonged to no project, no
library and no board — and the brief is deliberately board-agnostic while a composition is not. So the
field lives in `ApplicationDesignCard`, where the tree, the library and the catalogue are all in hand:
one board off the catalogue, one sentence, and **Start composing** opens the assistant *in the pane*
seeded with both answers and the project's root. The model composes through
`createProject/ComposeApplication` — the door reads the brief from that description itself — and the
card reads the written `composition.spire` back as the review (see *What is built now*). What the brief
*says* is not rendered separately there — the composition it produces is the reading, and the brief's own
six points are still available to chat (`BriefApplication` stays a door of its own).

**Gap 1 — a `compose` emitter with a validated repair loop (the core of the workflow).** A door that
takes `{brief, board}` and returns a `composition.spire` held to `parse_composition` +
`design_that_holds_together`, repairing with the concrete refusals exactly as `emit_valid_spec` and
`brief_application` do: a self-contained whole-file repair prompt (no chat state), bounded attempts, and
a failure that names the last refusal rather than falling through. This is the step that turns prose
into the file the scaffold and the fill already consume.

**Built.** See *What is built now* below — `createProject/ComposeApplication` is this door: brief and board
in, `compose_application` repairing against `parse_composition` + `design_that_holds_together` until it
holds, and the composition out.

**Gap 2 — a `board_facts` prompt block (highest leverage per line).** Render the chosen board's
`realized`, `devices`, `pins`, `companions` and `library_hints` into prose for the compose prompt, the
way `composition_block` renders a design for the fill. Without it the model invents exactly the facts a
person spent hours resolving — the companion's pins rather than the breakout's, the absence of a PMIC,
the library that actually ships — and `design_that_holds_together` refuses them only *after* the fact.
The block is small, reusable, and would have removed most of the manual session that produced
`sen66-reader.composition.spire`.

**Built.** See *What is built now* below — `board_compat::BoardFacts::design_block` is that block, rendered
into the compose prompt beside the brief, from the catalogue entry the caller named.

**Built — Gap 3's editor with live validation.** `CompositionViewer` is a `TextEditor` now. Every pause in
the typing re-runs `createProject/ParseComposition` (450 ms, on the text as it stands, with the check
before it cancelled by the keystroke that made it stale), and a refusal is drawn **beside the box** in
the core's own words with every broken rule at once; the design the text states is drawn beneath it by
the same `DesignReviewView` the wizard approves a design with. *Save* is `createProject/SaveComposition`
→ `idf_projects::save_composition`, offered only for a text that has just been checked: the core holds
it to the same parser and the same six rules **before** it writes, so an edit that does not hold
together cannot become the file the next leg reads — the panel's refusal and the tree's are one answer.
The text is written **as typed** (this is the one door where a comment in the file is the point, which
is why it is separate from the compose door's "keep a person's file" rule), and the record beside it
follows, so the tree's statements of its design cannot disagree. Nothing about YAML, a bus or a unit is
decided in Swift.

**Gap 4 — the brief's message structure, carried into `messages:`.** This was the open half of
`docs/composition-stages.md`: the structure of a message was decided at brief time in prose, named at
decomposition time, and re-decided by hand in the fill. It is **closed**, and closed the way that note's
discipline asks for — as one schema carried, not as a second validator:

- `DesignBrief.contracts` is the **one structure a brief holds**: a `message` name and its `fields`,
  each a `MessageField` — the *same* type a `messages:` declaration states — so a contract is not
  translated into a declaration, it *is* one. `validate_brief` holds it to the rule a declaration's own
  fields are held to (a name, a bare identifier, once each), because those fields become a `struct`
  in the generated code, and the brief prompt asks for them next to the `decided` cell they belong to.
- `compose_application` runs `promote_contracts` on each parsed answer, **before** `validate`: a message
  the composition names but does not declare gets the brief's declaration (fields in the brief's order,
  the sentence that leads the generated doc comment), a declared one is *refined* — a field only the
  brief names is added, an empty `type`/`description` is filled, a field only the design names stays —
  and a contract for a message the design never names is not declared at all, because a type nothing
  receives is refused as invented. A field whose `type` the two stages state *differently* is the one
  thing carried as a **problem**, so the repair turn is where a design that contradicts its own brief is
  settled — never a silent overwrite.
- The brief is held to `validate_brief` before the first model call: a contract injects structure, so a
  brief that does not hold together cannot be repaired by a model answering about a composition.

Nothing about a bus, a unit or a wiring edge came earlier with it: a contract names no mailbox and no
edge, and says nothing about how many messages an inbox takes — a *set* is still the decomposition's
question, and a contract naming a set's id is refused with the kinds it has to choose between.

## The one architectural decision

**Where board facts enter the pipeline.** Two structures are available, and only one keeps the discipline
`composition-stages.md` states — *prose is carried, never validated; structure is validated, never
paraphrased*:

- **As prompt prose at compose time (recommended).** `board_facts` renders the board into the compose
  prompt, beside the brief. Nothing new becomes structural, nothing new becomes a validator rule, and
  the board's own file stays the single description of the board. If the model still invents a pin,
  `design_that_holds_together` refuses it on the next pass — which is exactly the repair signal Gap 1
  consumes.
- **As more validator rules.** Tempting, and wrong *if it re-states the board*: a second description of
  the pins in code is free to drift from the YAML, which is the same failure as a second YAML reader in
  Swift that `ApplicationAuthoring`'s own comment refuses.

  **What `validate` still cannot do, and what was added instead (2026-06).** A composition now names the
  board it is for — `board: {board: waveshare-esp32-p4-wifi6, …}` — and `board_compat::check` resolves
  every resource against that board's **own file**, read through the same reader the seeder uses
  (`platform_codec::capability_blocks`). It is a *query* — "is this bus one of your `pins:`?", "does one
  of your `devices` hold this address?", "is your `timekeeping.rtc` a crystal or your own RC32K?" — not a
  second statement of the board, so it cannot drift from it: there is one file and one parser. It runs
  beside `validate` in `design_that_holds_together`, so an invented bus or a taken address is refused at
  design time rather than discovered on hardware, and it answers with the **proposed wiring** so a
  reviewer reads `sen66 on i2c (sda=GPIO7, scl=GPIO8) at 0x6B`. Rules that need only the spec stay in
  `validate`; rules that need the board live there and nowhere else. With the board's own facts in front
  of the model (`BoardFacts::design_block`, Gap 2) an invented pin is the exception rather than the rule,
  and where it still happens the refusal is the repair signal rather than the only defence.

The second fork is procedural, not structural: **is `compose` a new door, or `GenerateSpec` widened?**
`createProject/GenerateSpec` already runs the full emit-and-repair loop, but against the SwiftUI/Rust
`AppSpec` and with no board in its prompt. Widening it means one door that answers two different
questions (a bridge app, or an ESP-IDF composition) and an `AppSpec`-structured prompt that must branch;
a separate door means the composition's rules stay where `parse_composition` and
`design_that_holds_together` already live. The recommendation is the separate door, for the same reason
the brief is separate from the spec: they are different answers to different questions.

## MVP vs later

- **MVP:** `board_facts` block + a `compose` door with a bounded repair loop + the brief screen
  (Gap 0) so a person can start from words. That closes the loop from description to a reviewable
  composition, with `ApplicationAuthoring`'s existing apply/scaffold/fill/verify/build path unchanged behind it.
- **Later:** a runtime-loaded capability vocabulary, so a board that needs a new capability name stops
  being a Rust recompile — the same fork as the board note. Phase 21 took it as an additive overlay and
  Phase 6 moved that overlay into the graph: `capabilities/add` writes the `capability_vocabulary` node,
  startup and `platforms/reload` read it, so a new *name* is a person's tool call and a new *structure*
  is still a rebuild; `docs/runtime-loadable-vocabulary-plan.md` is the plan that started it.

## Risks and mitigations

1. **Invented board facts** — the #1 failure mode, and the mirror of the board note's "invented pins".
   Mitigate with the `board_facts` block and by letting `design_that_holds_together` be the refusal,
   not the discovery: a composed pin or companion that the board does not have must fail the first
   parse, not the first build.
2. **The prose decision evaporating between stages** — a brief's `decided` message structure was prose, the
   composition kept only the name, and the fill re-decided it. **Closed** by `DesignBrief.contracts` +
   `promote_contracts`: the structure is stated once, in the schema a `messages:` declaration uses, and
   carried into the file before the design is validated. The residual risk is the one this cannot
   remove — a brief that states no contract still leaves its structure to the fill, which is why the brief
   prompt asks for the structure beside the `decided` cell rather than as a separate question.
3. **Two authorities for one design** — `composition.spire` and `SPIRE.application.json`. The rule is
   already stated and tested (`design_for_scaffold`: the file decides, the record follows); a compose
   door must write the file and let the record follow it, never the other way round.
4. **A second validator** — any screen-side re-implementation of the rules is a drift risk. The editor
   calls `createProject/ParseComposition` for the reading and `createProject/SaveComposition` for the
   write; it never re-implements either, for the reason `ApplicationAuthoring` gives for not reading YAML
   in Swift. A save that skipped the core's check would be the second validator, one step later.

## Next time an application is designed

The working manual sequence — what produced `sen66-reader.composition.spire` and
`sen66-reader-design.md`, and what the built flow below automates — is:

1. **Talk the description through**, and let the brief surface the decisions a person should approve:
   what it senses, what it acts on, what it does over time, and what it does when something is missing.
2. **Choose the board and read its real facts** — `boards/<id>.yaml` and its chip — rather than the
   breakout's marketing page. `library_hints` is the library's own statement of how it is meant to be
   used and is worth more than any general advice about its protocols.
3. **Decide what the board cannot do, and say so in the file.** A board with no PMIC has no `power`
   facet; a board whose chip pins differ from the breakout's states the chip's pins. Absence is
   an omission, not an omission to paper over.
4. **Write `composition.spire`** — resources, components, actors, message kinds, mailbox sets, wiring,
   facets — then hold it to `createProject/ParseComposition` and fix every refusal before going on.
   (`Open design` in `ApplicationDesignCard` does exactly that as you type, and saves only a design
   that holds.) The traps, all hit once and worth hitting never again:
   - a resource's kind is `radio.bluetooth`, not `radio.ble`;
   - **an actor id may not collide with a component id** — the actor wrapping component `sen66` is not
     `sen66` (the ones that worked here are `sensor` and `hub`, with `clock` as the actor and `tick` as
     its message kind);
   - **message ids are `lower_snake`** — camel case normalises badly (`SetTime` comes out as
     `Settime`), so write the id in snake case and let the C++ name be the pretty one.
5. **Scaffold, fill, verify** — `createProject/Scaffold`, then `Fill`, then `VerifyApplication`, which
   holds the tree against the composition it carries. The composition a person edits stays the
   authority; `SPIRE.application.json` follows it.

## What is built now (2026-11)

The proposal above is implemented as a **chat flow**, the fourth beside **Add board…**, **Add
chip…** and **Add component…** — and, for the part that needs a tree to design *in*, as an **inline
conversation in the pane that owns the tree** (`ApplicationDesignCard`): pick the board, describe the
application, and the assistant composes through `ComposeApplication` while the pane holds the review.
It is additive: the wizard's deterministic path (`CreateProjectSheet`, then `ApplicationDesignCard` →
`ParseComposition` → `Scaffold` → `Fill`) and the direct compose leg still behind
`ApplicationAuthoring.compose` run the same handlers the chat reaches, so a design composed in the
pane and one composed by chat are composed by one implementation.

- **`application/create`** — a built-in, chat-structured intent (`platform_tools::application_create_intent`),
  seeded with the other foundation intents. Its patterns ("create an application", "new application",
  "create an app", "a firmware app", …) do not overlap a board capture or a component create.
- **`createProject/BriefApplication`** is now reachable from chat: the intent's tool surface
  (`APPLICATION_CREATE_TOOLS`) contains it, and every `createProject/*` name is answered by the
  coordinator (`is_coordinator_tool` → `dispatch_create_project`) rather than the registry. That list
  is advertised in `build_manager::create_project_tool_definitions`, because a tool has to be offered
  before a model can call it.
- **Gap 1 — `createProject/ComposeApplication`.** `application_spec::compose_application` is the
  compose leg: brief + board → `parse_spec` → `validate` + `board_compat::check` → `repair_request`,
  bounded by `MAX_DESIGN_ATTEMPTS`. It mirrors `brief_application` exactly (an injected async `call`,
  a self-contained repair turn, all problems at once), and returns the spec plus
  `idf_projects::render_composition` of it. The board the caller named is stamped onto the result, so
  a model that repeated the chip but dropped the id does not produce a file that retargets itself.
- **Gap 2 — `board_facts`.** `board_compat::BoardFacts::design_block` renders the board's `pins:`
  (including `grove.a`-style ports), its fitted `devices` (part, bus, address, roles), its `realized`
  capabilities and its `companions` into the compose prompt — the same facts `check` refuses against,
  so an invented pin is refused by the check the prompt already had the answer to.
- **The component rule, stated before the first answer.** A live compose run failed all three
  attempts on one mistake: a BLE driver written as though it *were* the actor that owns it — one id
  declared twice (a `component` and an `actor`), and that component named in `wiring`. The checks
  refuse both, and the repair turn fed the refusals back verbatim each attempt (`'{id}' is declared
  twice`; `a component has no ports and no mailbox`), but a model that never read the rule re-made
  it three times. The compose request now states the rule in the checks' own words — a `component`
  is **used, never wired** (no ports, no mailbox, never in `wiring` or a `sends_to`), and the
  component and the unit that uses it are **two units with two ids**, because every unit id is
  declared once across the whole composition — so the first answer carries the rule the refusal
  enforces, and the repair turn is what a mistake gets rather than what the rule gets.
- **Gap 4.** The brief states the structure of a message in `contracts` — a `message` name and its
  `fields`, in the same schema a declaration uses — and `compose_application` carries it into the
  decomposition with `promote_contracts`, before `validate` sees the design. A message the answer named
  but did not declare arrives with the brief's fields and line; one it declared is refined (a field
  only the brief names is added, an empty `type`/`description` filled, the design's own fields kept);
  one the design never names is not declared, because a type nothing receives is refused; and a field
  the two stages type *differently* is a repair problem rather than an overwrite. The compose request
  still carries the brief's `decided` cells **verbatim** (`brief_for_prompt`), so the prose a person
  saw and the structure that came from it cannot disagree.
- **The flow state.** `ApplicationFlow` (`Describing` → `Briefed` → closed) is remembered across
  turns by the coordinator, because "a PM2.5 meter with a touch screen" names no intent pattern and
  "yes, that's right" names nothing at all. The transition is read from **tool results**
  (`application_flow_after`), never from prose, and the flow closes on a `spec`, not on a brief.
- **Risk 3, closed on the compose side.** `ComposeApplication` takes an optional `rootDir`: the
  composition is written into that tree as `composition.spire` (`idf_projects::write_composition`),
  and the answer carries `file: { path, written, note }`. The write follows the rule the scaffold
  already heals by (`holds_only_the_design`): a file that holds only the design is replaced, a file
  with a comment or a hand edit is kept byte for byte and the note says so. `SPIRE.application.json`
  follows through `read_application_and_sync_record`, but only where a tree already keeps a record —
  the scaffold is what creates one. A compose without a `rootDir` writes nothing, exactly as before.
- **The scaffold is kept, not just written.** `Scaffold` materializes a tree and then stores the
  `ScaffoldSpec` it wrote from — its `files` (the emitted `main/main.cpp` among them), its fill roots
  and its structural set — as one `idf_scaffold` node beside the composition anchor
  (`composition_persist::store_scaffold_spec`, read back by `load_scaffold_spec`). The composition
  alone cannot answer what the scaffold emitted: board pins, opened bus handles and the pump are the
  scaffold's own output, and a verify or repair pass that runs after the fill holds only the filled
  tree. Present-but-unreadable is an error rather than "no scaffold", because the two lead a reader to
  opposite decisions. Best-effort, like the design record: a graph that cannot be reached does not
  fail a creation.
- **The gaps a file can clear are repaired, not just refused.** `BuildComposition` refuses to build a
  tree that does not match its composition, and that refusal used to be a dead end for anything but a
  person with an editor. It no longer is: a gap that names a file (`main/main.cpp:12 still declares
  … as a value-initialised bus handle`) is a rewrite away from cleared, so the door reads the scaffold
  it stored back, targets the files the gaps name (the scaffold's `fill_roots`/`structural_files`, the
  same permission a fill has), and asks for a whole-file rewrite per file — the design, the gaps, and
  what the scaffold wrote there before. Every answer goes through the fill's own normalizer
  (`idf_projects::prepare_filled_source`), so a refill cannot write what a fill could not have. The
  round is kept only if the gap count **strictly fell**; otherwise it is put back byte for byte and the
  refusal stands, and the answer says which happened in `refill: { rounds, gapsBefore, gapsAfter,
  rewritten, reverted, refused, unrepaired }`. A gap that names **no** file is not attempted: "the
  composition uses no `spire::Actor`" is a fact about the whole tree, and rewriting one file to settle
  it would be writing an architecture — that is a fill's work, and `unrepaired` says so. `refill:
  false` returns the refusal as it stands, and `force: true` never asks: it builds the tree as it is.
  **The permission is a fill's, with one file added for the repair's sake.** A tree the scaffold
  *finished* locks `main/main.cpp` — correctly, because a fill that re-derived the wiring is what broke
  a live application — and that is also the only file a wiring gap can be written in, so a repair may
  rewrite it (`generic_helpers::transcribed_source`: a structural C++ source directly inside a fill
  root). Nothing else moves: `main/board.hpp`, the manifests, the compile check and `composition.spire`
  stay locked for both, since the declaration is the other side of the agreement a call site is held to.
  An answer to the entry point is held to what made it structural — every `scheduler.spawn<…>` and
  every `board::open_<id>()` it carried must survive (`idf_projects::wiring_removed`), and one that
  deletes a unit or substitutes an opener is `refused`, not written.
  **The check runs the same rounds, and that is how the sheet gets them.** The wizard's tail is scaffold
  → fill → *check* → settle → build, and it never calls `BuildComposition`, so the leg that repairs for
  it is `createProject/VerifyApplication`: it sends `refill: true` and `maxRounds: 2`, the core runs the
  identical rounds (`settle_composition_gaps`, one helper for both doors) and answers with the same report
  beside the `ok`/`gaps`/`freshness` it always carried. **Two rounds, where the default is one**, because a
  run cannot ask again: a round's remaining gap is visible only to the next check, so the second pass is
  the one a person would otherwise finish by hand. **Off by default there** — a check that writes without
  being asked is one whose answer cannot be compared against the tree it just named — and the sheet names
  every file the core rewrote in the run's log, so a repair never lands silently.
- **The card's two doors (Gap 0, in the pane that owns the tree).** `ApplicationDesignCard` offers two
  ways into a review, and they differ only in where the design comes from. `Open composition.spire…`
  holds a file to `createProject/ParseComposition`. The describe door asks **the board first** — a
  picker over `platforms/list` filtered to `kind == "board"`, never a text field, because the design is
  resolved against that board's wiring and a hand-typed chip is the failure a build finds minutes
  later — and then the sentence. **Start composing** does not compose by itself: it seeds the
  conversation that opens under the step with the board's catalogue entry (id, chip, BSP), the person's
  description and `rootDir` = the open project, and the assistant composes through
  `createProject/ComposeApplication`. The transcript shows the person's own words rather than the seed
  (`SpireBridge.sendChatMessage(_:displaying:)`), and a model that asks something is answered in the
  same pane rather than in a sheet. Because the seed states `rootDir`, that door **writes
  `composition.spire` into the tree** (`compositionNote` says whether it was written or a person's file
  was kept), the card reads it back and offers `Scaffold in detail`, which runs the same pipeline it
  always did. Nothing is rendered in Swift: both doors are the core's answer, so what is reviewed is
  always something the core validated. It lives there rather than in `CreateProjectSheet` because a
  design written before the tree existed belonged to no project, no library and no board.
- **The read-back is a fact from the tool result, not a guess from prose.** `llm/complete` answers
  `composition_changed: true` only when this turn's `ComposeApplication` result says
  `file.written == true` (`coordinator::composition_written`); a kept person's file, a compose with no
  `rootDir` and a refusal all read as unchanged, so the card never re-reads a design that did not move.
  `SpireBridge.compositionTick` bumps on that flag and the card also checks once when a turn ends (a
  turn can write through another route); a `refreshing` guard keeps the two triggers from reading
  twice, and the check runs only while the conversation is open, so an unrelated chat turn does not
  read the tree. The reply's two siblings, `platforms_changed` and `components_changed`, are read the
  same way.
- **The editor's save (Gap 3, in the panel that reads the design).** `CompositionViewer` edits
  `composition.spire` and holds every edit to `createProject/ParseComposition` after a pause, so the
  refusal a person reads under the box is the one the scaffold would give. The write is
  `createProject/SaveComposition` → `idf_projects::save_composition`, which checks the text again
  **before** touching the file (a refused save writes nothing), writes it as typed — a comment in the
  file is the file's own, and this is the door where that is the point rather than a reason to keep the
  file from a compose — and lets `SPIRE.application.json` follow. `project/applicationDesign` now answers
  the composition's **own bytes** rather than a re-render of them, which is what makes an edit that began
  from the panel lossless.

The tree doors (`Scaffold`, `Fill`, `VerifyApplication`, `FinalizeManifest`, `BuildComposition`) are
on the surface for the person who asks for the tree, and the guidance says they are a **separate,
explicit** request — the flow's product is the composition, not a tree nobody asked for.

