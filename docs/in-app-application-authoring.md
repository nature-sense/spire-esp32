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

Steps 1–3 are the whole design, and they all happen outside Spire. Spire's own design story starts at
step 4 — it *consumes* a design and cannot yet *make* one.

## Feasibility verdict

**Mostly present; the generative middle is missing.**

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
| "here is what it should do" → structured reading | `createProject/BriefApplication` → `brief_application`: six fixed points, `said`/`decided`, repair ×3 | Exists — **Gap 0: no screen calls it** |
| "what does it need" → capability paths | `capability_vocabulary::is_known_path`, `unknown_names` (a misspelling is refused, not accepted) | Exists |
| "which board" → the catalogue and what it can really do | `~/.spire/spire-esp32/{boards,chips}/*.yaml`, `capabilities::resolved_profile` | Exists; no `brief.requires` → board ranking |
| "is the design legal" | `createProject/ParseComposition` → `parse_composition` + `idf_projects::design_that_holds_together` | Exists |
| "write it, then fix what it refuses" | `spec_gen::emit_valid_spec` + `build_repair_prompt` | Pattern exists, aimed at `AppSpec` only |
| describe → `composition.spire` | nothing | **Gap 1** |
| the board's real devices/pins/companions in front of the designer | nothing | **Gap 2** |
| edit → validate → edit, in one place | `CompositionViewer` (read-only) + `ParseComposition` | **Gap 3** |
| generate the tree from the reviewed design | `createProject/Scaffold`/`Fill`/`VerifyApplication`, `design_for_scaffold` | Exists |

The reason the loop is external is **not** missing tools. It is that no door takes *a brief and a
board* and returns *a composition*, and the one door that would start that conversation — the brief —
has no room behind it.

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
- **The repair pattern, proven** — `subsystems/project/spec_gen.rs::emit_valid_spec`: LLM → parse →
  `validate` → `build_repair_prompt` carrying the concrete violations → repeat, bounded. The generic
  `createProject/GenerateSpec` door runs this path (`ProjectCreationMessage::GenerateAppSpec`), aimed at
  the SwiftUI/Rust `AppSpec` — a different artifact from `composition.spire`, but the same shape of
  loop this workflow needs.
- **A read-only design view** — `project/applicationDesign` → `CompositionViewer`, which shows the
  design and the composition file beneath it and writes nothing.

## What needs building (effort order)

**Gap 0 — the brief's screen.** `briefApplication` is wired into the bridge and called by nothing;
`DesignBrief` appears in no view. The cheapest real win is not new machinery at all: a description
field in `CreateProjectSheet` that calls the door and renders the six points and the capability badges.
The door is already correct; the screen is missing.

**Gap 1 — a `compose` emitter with a validated repair loop (the core of the workflow).** A door that
takes `{brief, board}` and returns a `composition.spire` held to `parse_composition` +
`design_that_holds_together`, repairing with the concrete refusals exactly as `emit_valid_spec` and
`brief_application` do: a self-contained whole-file repair prompt (no chat state), bounded attempts, and
a failure that names the last refusal rather than falling through. This is the step that turns prose
into the file the scaffold and the fill already consume.

**Gap 2 — a `board_facts` prompt block (highest leverage per line).** Render the chosen board's
`realized`, `devices`, `pins`, `companions` and `library_hints` into prose for the compose prompt, the
way `composition_block` renders a design for the fill. Without it the model invents exactly the facts a
person spent hours resolving — the companion's pins rather than the breakout's, the absence of a PMIC,
the library that actually ships — and `design_that_holds_together` refuses them only *after* the fact.
The block is small, reusable, and would have removed most of the manual session that produced
`sen66-reader.composition.spire`.

**Gap 3 — an editor with live validation.** `CompositionViewer` is read-only and says so. Iteration
today is "edit the YAML, call `ParseComposition`, read the error". A pane that edits the text and re-runs
the same validator on every change — showing the refusals beside the line — makes the loop a gesture
instead of a round trip, and keeps the rule list in one place (the core's) rather than growing a second
answer in Swift.

**Gap 4 — promoting the brief's `decided` prose into `messages:`.** Still the open half of
`docs/composition-stages.md`: the shape of a message is decided at brief time in prose, named at
decomposition time, and re-decided by hand in the fill. Nothing yet carries `decided` into a declared
type's `fields`. This is not required for the workflow to work, but it is required for it to stop
re-deciding the same thing three times.

## The one architectural decision

**Where board facts enter the pipeline.** Two shapes are available, and only one keeps the discipline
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
  `validate`; rules that need the board live there and nowhere else. Gap 2 stays a gap for a different
  reason — a model that cannot *see* the board still invents it, and the refusal is the repair signal,
  not a substitute for the prompt.

The second fork is procedural, not structural: **is `compose` a new door, or `GenerateSpec` widened?**
`createProject/GenerateSpec` already runs the full emit-and-repair loop, but against the SwiftUI/Rust
`AppSpec` and with no board in its prompt. Widening it means one door that answers two different
questions (a bridge app, or an ESP-IDF composition) and an `AppSpec`-shaped prompt that must branch;
a separate door means the composition's rules stay where `parse_composition` and
`design_that_holds_together` already live. The recommendation is the separate door, for the same reason
the brief is separate from the spec: they are different answers to different questions.

## MVP vs later

- **MVP:** `board_facts` block + a `compose` door with a bounded repair loop + the brief screen
  (Gap 0) so a person can start from words. That closes the loop from description to a reviewable
  composition, with `ApplicationAuthoring`'s existing apply/scaffold/fill/verify/build path unchanged behind it.
- **Later:** the live-validating editor (Gap 3); `decided` → `messages:` promotion (Gap 4); and — the
  same fork as the board note — a runtime-loaded capability vocabulary, so a board that needs a new
  capability name stops being a Rust recompile.

## Risks and mitigations

1. **Invented board facts** — the #1 failure mode, and the mirror of the board note's "invented pins".
   Mitigate with the `board_facts` block and by letting `design_that_holds_together` be the refusal,
   not the discovery: a composed pin or companion that the board does not have must fail the first
   parse, not the first build.
2. **The prose decision evaporating between stages** — a brief's `decided` message shape is prose, the
   composition keeps only the name, and the fill re-decides it. This is Gap 4, and until it is closed
   the compose prompt must carry the brief's `decided` text verbatim into the message's `description`,
   the way `description` already travels into a generated doc comment.
3. **Two authorities for one design** — `composition.spire` and `SPIRE.application.json`. The rule is
   already stated and tested (`design_for_scaffold`: the file decides, the record follows); a compose
   door must write the file and let the record follow it, never the other way round.
4. **A second validator** — any screen-side re-implementation of the rules (Gap 3) is a drift risk.
   The editor calls `createProject/ParseComposition`; it never re-implements it, for the reason
   `ApplicationAuthoring` gives for not reading YAML in Swift.

## Next time an application is designed

Until this is built, the working manual sequence — what produced `sen66-reader.composition.spire` and
`sen66-reader-design.md` — is:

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
   The traps, all hit once and worth hitting never again:
   - a resource's kind is `radio.bluetooth`, not `radio.ble`;
   - **an actor id may not collide with a component id** — the actor wrapping component `sen66` is not
     `sen66` (the ones that worked here are `sensor` and `hub`, with `clock` as the actor and `tick` as
     its message kind);
   - **message ids are `lower_snake`** — camel case normalises badly (`SetTime` comes out as
     `Settime`), so write the id in snake case and let the C++ name be the pretty one.
5. **Scaffold, fill, verify** — `createProject/Scaffold`, then `Fill`, then `VerifyApplication`, which
   holds the tree against the composition it carries. The composition a person edits stays the
   authority; `SPIRE.application.json` follows it.
