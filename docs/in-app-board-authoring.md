# In-app board authoring

How to move "add a new board" from *Cline researching and writing catalogue YAML
externally* into *spire-esp32 doing it itself*. Written as a plan to come back to the
next time a board is added.

## Why this exists

Today the board-capture workflow is external:

1. Cline researches the board (docs page, wiki, schematic PDF, the platform BSP on
   GitHub, the ESP component registry).
2. Cline writes `~/.spire/spire-esp32/chips/*.yaml` and `~/.spire/spire-esp32/boards/*.yaml`.
3. Cline validates (`ruby -ryaml`, vocabulary refusals, the resolved profile via the dylib),
   then the app is restarted to re-seed the catalogue.

Spire then *consumes* those definitions to generate applications. The goal here is for
Spire to also *produce* them, emulating the same workflow end to end.

Its twins are `docs/in-app-application-authoring.md` and
`docs/in-app-component-authoring.md`: the same question asked of the *application* half — how
a described design becomes a `composition.spire` without Cline writing it — and of the
*component* half — how "add a driver for the SHT20" becomes code with a test that runs on this
machine. The board and the application meet at the board's facts, which a board capture
produces and a design step should be handed; the component is what a design is assembled from.

## Feasibility verdict

**Highly feasible.** The research tooling and the agent loop already exist; the part
Cline does (author → validate → re-seed) is the same primitives Spire uses for every
other task. What is missing is a defined *workflow* (one intent + its prompt), a
*validation/seed tool* the agent can call instead of hand-rolling `ruby` and a dylib
RPC, and one architectural decision (the capability vocabulary is compiled in).

## Mapping the Cline workflow onto Spire

| Cline step (today) | Spire equivalent | Status |
|---|---|---|
| `fetch_web_content` (docs, wiki, GitHub API, component registry) | `search/web`, `search/web_extract`, `search/wikipedia(_extract)` | Already exists |
| shell: curl schematic, git/GitHub raw fetches | `process_spawn`, `terminal_execute`, `git_*` | Already exists |
| PDF net-label extraction (hand-rolled Python/zlib) | nothing purpose-built | Gap (small) |
| write `chips/*.yaml`, `boards/*.yaml` | `filesystem_write` | Exists, unscoped |
| validate (parse, vocabulary refusals, resolved profile) | `capability_vocabulary::unknown_names`, `capabilities::resolved_profile` | Logic exists, no tool |
| restart app / query dylib to re-seed | `BootstrapPlatforms` (deletes+rewrites capability/pin/device nodes) | Mechanism exists, no trigger |
| the discipline: don't invent pins, absence-is-omission, cite the source | YAML comments + judgment | Gap — must be encoded in a prompt |

The reason the flow is external today is **not** missing tools — it is that no intent
tells Spire "capture a board", and no tool gives it the validate/seed feedback loop to
converge on its own.

## What already exists

- **Web research tools** — `spire-core/src/actors/web_search.rs`: `search/web`,
  `search/web_extract` (fetch + clean text from URLs, plain-fetch fallback),
  `search/wikipedia`, `search/wikipedia_extract`. `reqwest` is already a dependency.
- **Agent loop** — LLM actor + `actors/coordinator.rs`, intent router
  (`subsystems/planning/intent_router`), plan orchestrator, tool router. Intents seed
  from `config/intents.json` and from the ones compiled into the binary
  (`platform_tools::board_capture_intent`).
- **Tool registry** — `actors/tool_providers/builder.rs::build_default_registry` registers
  VS Code extension tools, project meta-actors, filesystem/git/process/search/terminal
  backends, build/idf tools, web search, the ESP component registry, and RAG.
- **Validation** — `src/capability_vocabulary.rs` (`unknown_names` + the embedded
  vocabulary) and `src/capabilities.rs::resolved_profile`.
- **Seeding** — `startup_phases.rs` / `ffi.rs` send `BootstrapPlatforms` from
  `Platform::load_registry()`; `platform_codec.rs::platform_seed_payload` flattens the
  blocks the seeder consumes.

## What needs building (effort order)

1. **`platform/validate` tool (highest leverage).** Parse the YAML, run `unknown_names`
   (and ideally the structure checks that today live only as prose in
   `schema/capabilities.yaml`), return the *named* refusal, and preview the resolved
   profile (`platform_seed_payload` → `seeder_input` → `resolved_profile`) so the agent
   sees the same `realizes`/`provides`/`carries`/`devices`/`pins` codegen will. This is
   the feedback loop that lets it iterate without a human in the middle.

2. **`platform/capture` (or `board/add`) intent + prompt section.** Given a name/SKU/URL:
   research → extract deterministic facts (id, chip, bsp, pins from BSP header/schematic)
   → author the two YAML files → `platform/validate` → report what it knows and what it
   could not confirm. The honesty discipline has to be written into the prompt: refuse
   unknown pins rather than guess, absence-is-omission, carry `# CONFIRM` comments.

3. **A seed/reload trigger.** `BootstrapPlatforms` is already idempotent (it deletes and
   rewrites capability/pin/device nodes); it is just not exposed as a coordinator method
   or tool. A `platforms/reload` turns "restart the app" into "the board is live when the
   agent finishes".

4. **Document/PDF extraction.** `search/web_extract`'s fallback does basic HTML; a
   schematic PDF comes back as garbage. Either shell out to `pdftotext` via the process
   tools, or add a small PDF-aware `doc_extract` tool.

5. **Scoped write target.** `filesystem_write` can write anywhere; a `platform/`-scoped
   authoring tool confined to `~/.spire/spire-esp32/{boards,chips}/` reduces the blast
   radius and keeps the seed invariant hard to break.

## The one architectural decision

The capability vocabulary is `include_str!("capabilities.yaml")` in
`spire_core::app_model::capability_vocabulary` — **compiled into the binary**
(the yaml sits beside the module in `spire-core/src/app_model/`), and that copy is the
**floor**. Adding a board/chip *within the existing vocabulary* (like the ESP32-C6) is
data-only, no rebuild. Adding a genuinely new capability *name* is an addition over that
floor: Phase 21 made the vocabulary runtime-loadable as an **additive overlay** and Phase 6
moved the overlay off the disk — its additions live on a `capability_vocabulary` node in the
shared knowledge store and are written with the `capabilities/add` tool, so "one line in the
vocabulary" is a tool call instead of a recompile.

The overlay is read at startup (`VocabularyInstallPhase`, and the FFI's own read) and again on
`platforms/reload` (`capability_overlay.rs`), and it may add a name, an `enum[...]` option or a
category — never remove or change the structure of what the binary validates against, because an
overlay that could weaken a structure would make every "strict on structure" guarantee local to
the machine it was checked on. So a new *name* is a person's to add; a new *structure* is still a
rebuild.
`docs/runtime-loadable-vocabulary-plan.md` is the plan that took the fork.

## MVP vs later

- **MVP:** `platform/validate` + `board/capture` intent + `platforms/reload`, reusing
  `web_extract` and the process tools for research (including `pdftotext` for schematics).
  This replaces most of the Cline loop for the common case.
- **Later:** runtime-loaded vocabulary; a proper PDF/doc tool; optionally a **wizard
  hybrid** — a form for the deterministic fields (id/name/chip/bsp) feeding the agent only
  the researched facts, which removes the "invented pins" failure mode because the user
  supplies what they know and the agent fills only what is verifiable.

## Risks and mitigations

1. **Invented pins** — the #1 failure mode. Mitigate with the honesty prompt + a validate
   step that surfaces unconfirmed `pins`/`companions` and the `# CONFIRM` convention.
2. **Stale graph** — capture writes YAML but the graph doesn't know until re-seed; fix
   with `platforms/reload`.
3. **Two seeding entry points** — the app seeds the knowledge store, the CLI seeds the
   project graph; a capture tool must write to (and reload) the same store the app reads.

## Next time a board is added

Until this is built, the working manual sequence (what produced the P4-Nano and P4-WIFI6
entries) is:

1. Research: docs page → wiki → schematic PDF (inflate streams for net labels) → platform
   BSP header/source on GitHub → ESP component registry. Never trust a pin that only one
   source states; carry `# CONFIRM from schematic` when the schematic is not readable. Every
   factual line in `library_hints` takes the same marker — `# Source: <url | document>` when
   confirmed, `# CONFIRM from <source>` when not — because the hints are prose a model reads as
   authoritative and nothing at load time can check them.
2. Write `chips/*.yaml` (new silicon) then `boards/*.yaml` (`realized`, `devices`, `pins`,
   `companions`, `library_hints`).
3. Validate: `ruby -ryaml` both files; restart the app and confirm the seed count
   increments with zero `not in the vocabulary` refusals; query
   `python3 tools/spire_rpc.py capabilities/profile '{"board":"<id>"}' target/release/libspire_esp32.dylib`
   (app must be closed — the graph is single-writer).

**A board's `id` is now what an application design resolves against**, so a new entry is not
"documentation" — it is the thing that answers *is this part on a bus this board has, at an address
nothing else holds, and does the board realize the capability the design asks for?* for every
composition that names it (`build/board_compat.rs`, run beside `validate`). Two consequences worth
knowing when writing one:

- **`chip` and `bsp` do not identify a board.** Several boards share a chip, and a family BSP is shared
  by the whole family (both P4 boards here use `waveshare/esp32_p4_platform`), so an app that names only
  those two names no board and is refused as soon as it declares a resource.
- **`pins` is a bus vocabulary, so name it as a design would.** A Grove port written as a tree
  (`grove: { a: { i2c: [GPIO2, GPIO1] } }`) is addressed as `grove.a`; an SDMMC slot written `sd` also
  answers a design that says `sdmmc` (the protocol alias lives in `board_compat`). Anything else must
  match exactly, and a mismatch is refused by name with the board's real buses listed.
4. If the board shares a capability with another board through a different companion,
   check the resolved `via` is the right chip (see the `via_chip` carried-companion fix in
   `src/capabilities.rs`).

---

## Implementation (MVP, landed)

The three primitives the workflow needed are tools on the agent's own registry
(`crates/spire-esp32/src/actors/platform_tools.rs`):

| Tool | What it does |
|---|---|
| `platform/validate` | `{yaml}` or `{path}` (mutually exclusive), optional `kind`. Parses the YAML, checks the typed `Platform` structure, runs the vocabulary (`unknown_names`, `unknown_device_roles`), and returns `{ok, refusals, schema_error, parse_error, preview}`. `preview` is `seeder_input` — exactly what the graph will store. |
| `platform/write` | `{kind, content, id?, overwrite?}`. Validates first and refuses anything `platform/validate` would refuse. Writes `<id>.yaml` to `boards/` or `chips/` (respecting `$SPIRE_BOARD_DIR`/`$SPIRE_CHIP_DIR`), refuses separators/`..`, and will not replace an existing file without `overwrite: true`. |
| `platforms/reload` | Re-runs the startup seed (`platform_codec::seed_platforms`) against the **same** graph the startup phase seeded, then optionally resolves `{board}` and returns its profile. Idempotent: `BootstrapPlatforms` deletes and rewrites the platform/capability/pin/device nodes. |

`platform/validate` and `platform/write` are registered by `build_default_registry`;
`platforms/reload` is registered by `register_platform_reload` because it must be bound to the right
graph — the app's **knowledge** store (`ffi.rs`) or the CLI's project graph (`main.rs`). The
coordinator also answers `platforms/reload` as a plain RPC.

The seed itself moved out of `PlatformBootstrapPhase` into `platform_codec::seed_platforms`, so a
restart and an in-app reload cannot disagree about the catalogue.

### The `board/capture` intent

The intent is **built in**, not a deployment artifact: `platform_tools::board_capture_intent()`
holds it and `startup_phases::seed_intents` writes it into the graph, so it exists with no
`config/intents.json` on disk.

That is deliberate. Board configuration is *foundation*, not project data — opening a different
project must not remove the way to add a board — so the intent is seeded wherever the router reads:

| Host | Where it lands | How |
|---|---|---|
| App (FFI) | shared knowledge store | `ffi.rs` seeds it next to the platform catalogue; the `IntentRouterActor` is bound to that store |
| CLI | project graph | `IntentsBootstrapPhase` seeds it *after* the config bootstrap (which clears the `intent` subtype) |

`config/intents.json` still exists for a project's *additional*, project-specific intents. If it
defines `board/capture` too, the built-in entry wins, because it is seeded last.

```json
{
  "name": "board/capture",
  "description": "Capture a board and its silicon into the platform catalogue",
  "patterns": ["capture a board", "capture board", "add a board", "add board", "new board", "board capture"],
  "handler": "",
  "action": "capture_board",
  "priority": 6
}
```

The empty `handler` is deliberate: `IntentRouterActor` routes it to `Chat`, and `RouteResult::Chat`
now carries the matched `intent_name`. The coordinator's chat fall-through appends
`platform_tools::board_capture_guidance()` to the system prompt when that name is `board/capture`.

The guidance is the discipline the external workflow had: the research order (docs → wiki/BSP →
schematic → component registry), chip-before-board, chip facts on the chip and measured facts on the
board, absence-is-omission, `# CONFIRM from <source>` for anything not confirmed by two sources, and
the loop `validate → write chip → validate → write board → platforms/reload {board} → read profile`.

### Still out of scope

- Runtime-loaded vocabulary (an unknown name still needs a schema edit + rebuild).
- A purpose-built PDF tool (`pdftotext` through the process tools is the MVP path).
- The wizard hybrid that removes invented pins by taking the deterministic fields from the user.
