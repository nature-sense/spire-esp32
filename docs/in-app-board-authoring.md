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

Its twin is `docs/in-app-application-authoring.md`: the same question asked of the
*application* half — how a described design becomes a `composition.spire` without Cline
writing it — and the two meet at the board's facts, which a board capture produces and a
design step should be handed.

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
  from `config/intents.json`.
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
   (and ideally the shape checks that today live only as prose in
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

The capability vocabulary is `include_str!("schema/capabilities.yaml")` — **compiled into
the binary**. Adding a board/chip *within the existing vocabulary* (like the ESP32-C6) is
data-only, no rebuild. Adding a genuinely new capability *name* requires editing the schema
**and rebuilding Rust**.

For the flow to be fully self-contained, the vocabulary eventually needs to move to a
runtime-loaded file (like the boards/chips YAML already are), so "one line in the
vocabulary" becomes a data write + re-seed instead of a recompile. Not needed for an MVP;
it is the fork in the road.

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
   source states; carry `# CONFIRM from schematic` when the schematic is not readable.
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
