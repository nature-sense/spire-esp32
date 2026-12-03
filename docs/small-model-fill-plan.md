# Small models for the unit fill — plan

**Status:** design complete, not implemented.
**Key idea:** use a small on-device model (Apple Foundation Models, ~3B) for the
*per-unit fill* step by making its context a **deterministic projection of the
spec**, not a search — so a small window stops being a capacity problem.

## Why this can work

The repo already externalizes context out of the model:

- a local, keyless embedder — `all-MiniLM-L6-v2` (384-dim) on Metal
  (`spire-core/src/embedder/candle_embedder.rs`);
- a RAG actor with AST-interface search — `RagMessage::FindInterfaces` retrieves
  `astFunction`/`astClass` nodes and `GraphSymbol::from_attr_node` projects each
  onto `symbol_id + file_path + span + signature + return_type + body`
  (`spire-core/src/actors/rag.rs`, `models/analysis.rs`);
- structural validation + retry — `llm_rewrite` runs a tree-sitter
  `cpp_syntax_check`, keeps refused answers, and feeds the specific error back
  (`idf_projects.rs`, `coordinator.rs:830-906`);
- targeted edits — `ast_parse.rs` / `ast_printer.rs` / `targeted_edit.rs`.

And codegen is scoped to **one unit**, not a whole application: an actor unit's
entire generation context is its `Unit` stanza, its scaffolded contract header,
the peer signatures it sends to, the devices it wraps, the shared value types,
and the framework boilerplate — a few hundred to ~2k tokens.

## Core principle

The context for a unit's fill is a **transcription of the unit's own slice of the
graph**, because `sends_to` / `uses` / `message` / `pulls` / `pushes` are typed
`Unit` fields (`application_spec.rs:164-238`) and the contract headers are
scaffolded deterministically (`actor_unit_header` / `stage_unit_header`,
`idf_projects.rs:3642`, `:4095`). RAG is the *fallback* for what the spec does
not hold (a `uses` component whose public API is not in the scaffold).

## Part A — the per-unit context assembler

The existing `actor_unit_edit_request` / `stage_unit_edit_request`
(`idf_projects.rs:8643`, `:8842`) are the assembler today, but unbudgeted. The
change is to **split context into a cached static tier and a tiny per-unit
tier**.

### Inputs (all existing fields / deterministic functions)

| Input | Source |
| --- | --- |
| unit stanza | `unit_block` (the `Unit` YAML slice) |
| contract header | `actor_unit_header(app, unit)` / `stage_unit_header(unit)` |
| message type + set kinds | `message_type_name` + `app.message_set(...)` |
| peers sent to | `actor_peers(app, unit)` -> `ActorPeer { id, type_name, ident, message }` |
| devices wrapped | `unit_devices(app, unit)` -> `DeviceHandle` |
| wrapped component APIs | `uses_apis` |
| cycle branch | `is_on_a_cycle(app, unit)` |
| stage ports | `pulls` / `pushes` |

### Outputs

```rust
struct PeerSurface { name: String, message_type: String }          // ctor order
struct DeviceSurface { param: String, handle_ty: String, medium: bool }

struct UnitFillContext {
    unit_block: String,                 // the YAML stanza
    header: String,                     // the scaffolded contract header
    peers: Vec<PeerSurface>,            // ActorRef<Message> signatures only
    devices: Vec<DeviceSurface>,
    component_apis: String,             // uses_apis
    on_a_cycle: bool,                   // picks ctor invariant + test shape
    message_kinds: Vec<String>,         // for a message *set*
    port_types: (Option<String>, Option<String>), // stage: (pulls, pushes)
    what_the_user_says: String,
}

fn unit_fill_prompt(app: &ApplicationSpec, unit: &Unit, ctx: &UnitFillContext) -> String;
fn static_rules_preamble(kind: UnitKind) -> &'static str;   // cached, sent once
```

- **Static tier** (`static_rules_preamble`, identical per unit): the framework
  invariants — `on_message` is a reaction, wrapped component stays
  framework-agnostic, header=contract/source=code, refusal by `return false`,
  TODO discipline. Never competes for the window.
- **Per-unit tier** (`unit_fill_prompt`): stanza + contract header + peer
  signatures + device handles + component APIs + the one cycle/peer branch +
  the user's ask.

## Part B — the measurement harness

New file `crates/spire-esp32/tests/small_model_fill_live_measurement.rs`,
mirroring `targeted_edit_live_measurement.rs` / `brief_repeatability_live_tests.rs`
(`#[ignore]`-gated, runtime key skip, real `complete_prompt_with_usage`).

**Two arms, one fill task:** A = 27B + existing full prompt (baseline);
B = bounded `unit_fill_prompt`.

**Scored per run:** prompt/completion tokens (provider-reported), first-attempt
`cpp_syntax_check` pass rate, retry-needed rate, collapse signature
(`describe_collapse`), repeatability, and the gold standard — the produced files
compile and pass the scaffold's own `actor_unit_test`.

**Knobs:** `SPIRE_FILL_RUNS`, `SPIRE_FILL_URL`, `SPIRE_FILL_MODEL`, a fixture
override. Record "What it has already said" in the header, like the other
harnesses.

## Staging

1. **Fidelity-neutral proof (no AFM):** run arm B against the 27B — the bounded
   prompt must produce files that compile + pass the scaffold test at the same
   rate as arm A. This proves the assembler loses no information.
2. **Keyless backend:** `CompletionBackend` trait + `LlmProvider::AppleFoundationModels`,
   moving the `api_key`/`Bearer` guard out of the shared path
   (`llm.rs:570, :750, :856`) into the OpenAI backend.
3. **The verdict:** run the harness against AFM. Caveat: AFM's tokenizer is not
   OpenAI BPE, so compare characters in/out, pass rate and repeatability; treat
   token counts as provider-specific.

