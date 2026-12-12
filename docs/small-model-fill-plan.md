# Small models for the unit fill — plan

**Status:** Part A (the assembler), the Stage 1 harness, Stage 2 (the keyless on-device
backend) and the Stage 5–7b fixes are implemented, and Stages 3, 4, 5 and 6 have been measured
on one unit. The bounded request is answered and parses every time; the full one sits within a
token of the on-device model's 8192-token window and is refused a third to two thirds of the
time. Neither arm produces an answer that **is** the unit: Stage 5 added the leg that says so
(`implemented=`, 0/m on both arms) where `compiled && passed` said 1/1 for a source that
declared nothing. Stage 6 folded an inline class into out-of-line definitions, which made a
model's answer *fillable* (`implemented=` 0/6 → 1/6 on the same bytes) and exposed the real
gap: the actor's header held no member for the component the unit wraps. Stage 7 closes that
in the scaffold — `uses: <library component>` is now a **member of the header**, with the type
the design states (`type: rolling_average::RollingAverage`) — so the state four of six answers
invented is already in the contract. Stage 7b applies the same rule to a **stage**, where the
gap failed silently instead of being refused: its header holds what it wraps too, and the TODO
names the body the calls on that member belong in. Stage 7c closes the half 7b named: a stage
that `uses` a **driver** holds it, built from a bus handle its **constructor** takes, and
`main/main.cpp` for a ramen design is **generated** — every stage constructed, every edge the
design states transcribed as one `>>`. Stage 7d closes the silence 7c left in the other direction:
a unit that `uses` a driver the library has **not** written is told so, with the one repair, in its
header and in its fill's prompt, instead of reading as a unit that wraps nothing. Stage 7e makes the
pump 7c's `main/main.cpp` asks for one the build can accept: `main/` names `toolkit`, so the
`spire::Task` that paragraph tells the fill to write is an include that resolves. Stage 7f reads
the request a **stage**'s fill is actually sent — through `unit_fill_request`, the entry point no
test had called — and pins the facts 7b–7e put in the header and in `main/` where the model reads
them; it also corrects one word Stage 7 wrote, because the request the harness measures is not yet
the one the product sends. Stage 7g pins the **other** side of that sentence: the branch the product
does take, which no test had ever driven at all. Stage 7h takes the decision 7f measured and 7g pinned —
the product now sends the **bounded** request, and `unit_edit_request` stays as the measurement's arm A and
the assembler the projection comes from. Stage 7i gives a ramen chain a **clock**: `every_ms` on the source
stage is the period `main/`'s pump keeps, the stage declares `pump()`, and `main/` runs the one `spire::Task`
that calls it — so a scaffolded chain runs rather than describes. Stage 7j makes the gate's third leg the
**product's** verdict: a source that is not the unit is rolled back by the spine, not only counted by the
harness. Stage 7k measures a **stage** through the product's own door (`component_edit_request`), and 7l
deepens the fixture — a library that computes and a design that declares its message fields — and pins the
one fact the bounded request cannot carry: a declared field is in `messages.hpp` and in the full request's
composition, and not in the bounded request a fill is sent. Stage 7m wires the **deep** arm — the one that
asks whether an answer calls the library it was handed — and measures the declared block at ~59 tokens
(0.7% of the window), so 7l's limit becomes a priced decision rather than an open one. The arms were then
**run** on-device (2026-04-12): the bounded request filled **2/3** of the actor fixture against the full
request's **0/1** (refused 2/3 for exceeding the window), and the deep arm's answers called the library
3/3 but named the declared field **0/3** — so 7l's hole is measured, and the bounded request is not the
weaker prompt.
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
| wrapped component type names | `qualified_types(header)` — read from each header, never predicted from the id |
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
    on_a_cycle: bool,                   // picks ctor invariant + test structure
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

### What landed (2026-03-12)

The plan's two aspirational pieces became one entry point and two static strings,
and the peer/device surfaces reuse the scaffold's own resolvers rather than new
structs:

- `unit_fill_request(root, ident, kind, instruction)` — the bounded request, the
  sibling of `unit_edit_request` (`idf_projects.rs:8376`).
- `UnitFillContext` (private) — the per-unit projection:
  `unit_design_block` (the stanza, with peer message types resolved), the header
  read from disk, `wrapped_components_section(unit_uses_apis(..))`, the
  `unit_devices` lines, `is_on_a_cycle`, and the user's words.
- `ACTOR_FILL_RULES` / `STAGE_FILL_RULES` — the static tier (`static_rules_preamble`
  in the sketch above).
- `tests/small_model_fill_live_measurement.rs` — the offline fidelity/size test
  plus the `#[ignore]` live A/B (`SPIRE_FILL_RUNS`, `SPIRE_FILL_URL`,
  `SPIRE_FILL_MODEL`).

Measured on the `PM25_METER` → `air_quality` fixture (chars/4 estimate): the full
request is **6722 tokens**, the bounded one **2040** — **69% smaller** — while still
carrying the class, the message, the peer and its message, the wrapped component and
the user's instruction. The live arm (provider tokens, first-attempt
`cpp_syntax_check`, collapse, repeatability) is the next thing to run.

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

The gold standard is not a second prompt. Both arms ask for the unit's **source**
(declarations stay in the header, the host test beside it is the scaffold's), so the gate
is `build_host_test` + `run_host_test_binary` on `components/<unit>/src/<unit>.cpp` — the
same two calls the modify spine already makes, one file wide.

**Knobs:** `SPIRE_FILL_RUNS`, `SPIRE_FILL_URL`, `SPIRE_FILL_MODEL`, `SPIRE_FILL_PROVIDER`,
`SPIRE_FILL_ANSWER_DIR` (keeps every reply and the gate's transcript on disk), a fixture
override. Record "What it has already said" in the header, like the other
harnesses.

## Staging

1. **Fidelity-neutral proof (no AFM):** run arm B against the 27B — the bounded
   prompt must produce files that compile + pass the scaffold test at the same
   rate as arm A. This proves the assembler loses no information.
2. **Keyless backend:** `CompletionBackend` trait + `LlmProvider::AppleFoundationModels`,
   moving the `api_key`/`Bearer` guard out of the shared path (it sat in front of
   `complete`, `complete_with_messages` and `complete_with_tools`) into the OpenAI
   backend.
3. **The verdict:** run the harness against AFM. Caveat: AFM's tokenizer is not
   OpenAI BPE, so compare characters in/out, pass rate and repeatability; treat
   token counts as provider-specific.

### Stage 2, as built (2026-03-12)

`spire-core/src/subsystems/llm/llm.rs`:

- `LlmProvider { OpenAi, AppleFoundationModels }` — a **field on the profile**
  (`LlmConfig::provider`, `#[serde(default)]`, so every profile written before it
  existed still deserialises to `openai` and behaves exactly as before). A provider is
  a property of the connection, next to the endpoint and the key; it is never inferred
  from an empty key or a non-`http` endpoint.
- `trait CompletionBackend` (`name`, `complete(config, prompt, role) -> LlmCompletion`)
  with two implementations:
  - `OpenAiBackend` — everything the codebase already had (pooled client, the
    wake-from-sleep `post_with_retry`, `request_body_for`, the `choices`/`usage` reply),
    plus **the key guard and the `Authorization` header**, which belong to this wire
    alone. `require_key` asks `LlmProvider::needs_api_key()`; `require_wire` refuses
    `messages`/`tools`/`stream` requests from a non-OpenAI profile in one sentence
    instead of sending them.
  - `AppleFoundationModelsBackend` — keyless and socketless. It spawns the local
    helper named by `api_url` (a **path** for this provider, falling back to
    `spire-afm-bridge` on `PATH`), writes one JSON object to its stdin, closes stdin,
    and reads `{"text":…,"usage":{…}}` or `{"error":…}` back, under the same 900 s
    stall guard as an HTTP request (`kill_on_drop` takes the child with it). No token
    count is invented: a helper that cannot count omits `usage` and the fields stay 0.
- `LlmActor::complete` is now the provider-neutral half and runs once for both: the
  prompt log (`keep_prompt`), the entry line naming provider/model/budget/endpoint, and
  the dispatch through `LlmActor::backend(config)`.

`tools/afm-bridge/` (spire-esp32): `main.swift`, `build.sh`, `README.md` — the Swift
side of that contract, because Foundation Models is a Swift framework and a JSON object
per request is a contract that survives an SDK change (and that a shell script can
stand in for).

`spire-core/tests/llm_provider_tests.rs` — eight offline tests: the helper is run and
its answer becomes the completion (text + usage + what the model was asked), a keyless
profile is **not** refused for its missing key, a helper's `error` reaches the caller
(whether it exits 0 or, like the real bridge, exits non-zero with the object on stdout —
the first live attempt reported only `exited 1:` until that was fixed), an answer with no
`text` is refused, an `openai` profile with no key still gets the original sentence, a
profile without `provider` parses as `openai`, and a profile saved to the store reads
back with its provider intact.

Two things Stage 2 does **not** claim: `max_tokens`/`temperature` reach the bridge but
the helper runs the framework's own defaults, and chat/tool/stream requests are
OpenAI-only by design (they are that wire's vocabulary) — a base profile on the
on-device provider says so plainly rather than failing obscurely. Stage 3's harness
uses one-shot completions, which both providers serve.

The Stage 1 harness now selects the provider too: `SPIRE_FILL_PROVIDER=apple_foundation_models`
with `SPIRE_FILL_URL` holding the helper's path runs both arms through the on-device
backend, skips the api-key gate (there is no key), and — because Foundation Models
reports no tokenizer — asserts the size claim in **characters** and prints that it did. A
provider that *refuses* a request (the on-device model does, when the prompt exceeds its
window) is recorded as `refused=` on that arm and the other arm is still measured, so the
run produces a verdict instead of stopping at the first refusal. Verified offline with a
script in place of the helper — both arms answered through the backend, both parsed, neither
collapsed — and then against the real model, below.

### Stage 3, measured (2026-03-12)

`tools/afm-bridge/build.sh` builds clean against the macOS 27 SDK (Swift 6.4) and speaks the
contract: one request object on stdin, one reply object on stdout, exit 1 with an `error`
object when it cannot answer. The model itself answered once Apple Intelligence had finished
downloading its assets (`modelNotReady` until then — the same sentence, correctly reported).

The command is the Stage 1 one with the provider knob, three samples per arm, five times over:

```text
SPIRE_APP_NAME=spire-esp32 SPIRE_FILL_PROVIDER=apple_foundation_models \
SPIRE_FILL_URL=$PWD/tools/afm-bridge/spire-afm-bridge SPIRE_FILL_RUNS=3 \
cargo test -p spire-esp32 --test small_model_fill_live_measurement -- --ignored --nocapture
```

One run, verbatim — the run in which the full arm was refused twice:

```text
  fixture air_quality · estimate full 6722 tok · bounded 2040 tok
  A/full #1 refused: … exited exit status: 1: Content contains 8193 tokens, which exceeds
                     the maximum allowed context size of 8192.
  B/bounded #1 answered in 52.7s: 6653 chars · syntax_ok=true collapsed=false
  A/full #2 answered in 37.4s: 2390 chars · syntax_ok=true collapsed=false
  B/bounded #2 answered in 7.8s: 894 chars · syntax_ok=true collapsed=false
  A/full #3 refused: … Content contains 8194 tokens, which exceeds …
  B/bounded #3 answered in 8.0s: 919 chars · syntax_ok=true collapsed=false
A/full      calls=1 prompt=0 completion=0 first-pass-syntax=1/1 collapsed=0 repeatable=false
            refused=2 (… 8193 tokens, which exceeds the maximum allowed context size of 8192.)
B/bounded   calls=3 prompt=0 completion=0 first-pass-syntax=3/3 collapsed=0 repeatable=false
usage: the on-device provider reports none (no tokenizer) — chars instead
```

Five such runs, three samples per arm each:

| run | A/full answered · parsed · refused | B/bounded answered · parsed · refused | wall |
| --- | ----------------------------------- | ------------------------------------- | ---- |
| 1 | 2 · 2/2 · **1** | 3 · 3/3 · 0 | 121 s |
| 2 | 2 · 2/2 · **1** | 3 · 3/3 · 0 | 138 s |
| 3 | 2 · 2/2 · **1** | 3 · 3/3 · 0 | 124 s |
| 4 | 1 · 1/1 · **2** | 3 · 3/3 · 0 | 189 s |
| 5 | 3 · 3/3 · 0 | 3 · 3/3 · 0 | 99 s |
| **all** | **10 · 10/10 · 5** | **15 · 15/15 · 0** | |

**What the numbers say:**

- **The full request sits *on* the window, and is refused about a third of the time.** The
  model's own count of arm A is **8193–8194 tokens against an 8192-token context** — 1 or 2
  tokens over — and 5 of 15 attempts were refused outright with that sentence before a token
  was generated. The refusals are not positional — one run lost #1 and #3, another answered all
  three, the remaining three lost exactly one each — so this is a boundary the request straddles
  rather than a warm-up artefact: an identical prompt is admissible one minute and inadmissible
  the next.
  `estimate_tokens` puts the same request at 6722, ~22% low, so the local estimate is a floor
  and can never be spent as a budget.
- **The bounded request never came near the boundary: 15 of 15 answered, 15 of 15 parsed on
  the first attempt**, nothing collapsed, 2040 estimated tokens against the 8192 window. Its
  answers are short and fast — 821–1137 characters, typically ~8 s — with one 6653-character
  outlier at 53 s.
- **Neither arm is repeatable.** Identical prompts produced different files in every run
  (`repeatable=false` on both, and a single answer counts as *not* a repeat), so the fill keeps
  its validate-and-retry loop. One shot is not a strategy on this model.
- **`syntax_ok` is the floor, not the gate.** A ~900-character answer that parses is not
  obviously a whole actor; what separates "a short file that parses" from "the unit" is the
  gold standard — compile it and pass the scaffold's `actor_unit_test`. Stage 4 measures that
  below, and it changes the verdict. Arm A is also not *worse* when it is served (10/10
  parsed): what the projection bought here is admissibility first, and latency second.

Two things the harness had to learn to say this honestly: a refusal is **recorded**
(`refused=` on that arm) instead of panicking, because "the full request does not fit" is one
of the results being asked for and crashing there would discard the arm that matters; and an
arm with one answer reports `repeatable=false`, since one sample demonstrates nothing.

### Stage 4, measured (2026-03-12) — the compile-and-test gold standard

The structural check was measured *before* the compile gate existed, and the Stage 3 numbers
say what it is worth: it decides whether a reply is **a file**, not whether it is **code**.
`small_model_fill_live_measurement` now runs the real gate on every answer — the reply is
written to `components/air_quality/src/air_quality.cpp`, built with
`cmake --build --clean-first`, then run through the scaffold's own `actor_unit_test` with
`ctest`. That is `build_host_test` + `run_host_test_binary`, the two calls the modify spine
already makes; it costs **1–2 s per answer** against 8–30 s to generate one.

`the_compile_gate_judges_the_filled_source` is the offline control, and it is what makes the
`compiled=` column mean anything: the scaffold's own source builds and its test passes; a body
naming a type nothing declares — which `cpp_syntax_check` accepts, the exact gap the compiler
is there for — does **not** compile; and a source that builds but aborts when the test binary
starts does **not** pass. Every one of those assertions is on a verdict the gate produced, not
on a mock.

Two runs, three samples per arm, same command as Stage 3:

| run | A/full answered · parsed · **compiled · passed** | B/bounded answered · parsed · **compiled · passed** |
| --- | ------------------------------------------------ | --------------------------------------------------- |
| 1 | 1 · 1/1 · **0 · 0** (2 refused) | 3 · 3/3 · **0 · 0** |
| 2 | 1 · 1/1 · **1 · 1** (2 refused) | 3 · 3/3 · **0 · 0** |

Verbatim, the run in which the full arm's answer cleared the gate and none of the bounded
ones did:

```text
  A/full #2 answered in 29.2s: 1522 chars · syntax_ok=true collapsed=false · compiled=true test-passed=true (+2.2s)
  B/bounded #2 answered in 8.1s: 895 chars · syntax_ok=true collapsed=false · compiled=false test-passed=false (+0.7s)
    does not compile: …/air_quality.cpp:3:10: fatal error: 'spire/actor.hpp' file not found
A/full      calls=1 … first-pass-syntax=1/1 …
            gold-standard: compiled=1/1 test-passed=1/1
B/bounded   calls=3 … first-pass-syntax=3/3 …
            gold-standard: compiled=0/3 test-passed=0/3
            first gate failure: does not compile: … 'spire/actor.hpp' file not found
```

**What the numbers say — this is the stage's verdict, and it reverses Stage 3's headline:**

- **The gate is not a wall.** In run 2, arm A's second sample — the only answer that arm
  served that run — **compiled and passed the unit's own test**. The tree, the fixture and
  the gate are right, and a model answer *can* satisfy all three — the positive control the
  offline test could only prove on the scaffold. Stage 4b reads those bytes back and shows
  the limit of that claim: an answer can compile and pass while contributing nothing at all.
- **`syntax_ok` does not predict `compiled`.** 6 of 6 bounded answers parsed; **0 of 6
  compiled**. Every one was accepted by `cpp_syntax_check`; not one could be built. Whatever
  the bounded prompt buys in admissibility, it does not buy code.
- **The failure is a missing *fact*, not a missing *size*.** At least three of the six invented
  a framework include that does not exist (`<spire/actor.hpp>` in both run 2 answers, `<spire.hpp>`
  in run 1's first); the framework's header is `<actor.hpp>`, and the bounded request condenses the
  framework block to one sentence and never states the include path. One used `rolling_average` as
  a type name instead of `rolling_average::RollingAverage`. One full-request answer re-declared
  `class AirQuality` inside the source (`redefinition of 'AirQuality'`) — the "one file" mis-scope,
  in the arm that had more context, not less.
- So the projection's **structure** survived (Stage 1's claim holds) and its **code** did not.
  The next increment is not a smaller prompt: it is the **include paths and the wrapped
  components' qualified names** in the bounded context — and validate-and-retry fed by the
  compiler's own line, which the gate now produces for free.

### Stage 4b, measured (2026-03-12) — the answers, finally, on disk

`compiled=` is a verdict; it is not a diagnosis, and the bytes that earned it died with the
fixture's temp dir. `SPIRE_FILL_ANSWER_DIR` now keeps them — the reply (`*.cpp`), the gate's whole
transcript (`*.gate.txt`) and each refusal's sentence (`*.refused.txt`) — so a rate can be read
back into *which* clause of the prompt failed. One run, three samples per arm, the Stage 3 command
plus one variable:

```text
SPIRE_FILL_ANSWER_DIR=/tmp/spire-fill-answers …
```

```text
  A/full #1 answered in 24.3s: 768 chars · syntax_ok=true collapsed=false · compiled=true test-passed=true (+3.3s)
  B/bounded #1 answered in 15.4s: 1767 chars · syntax_ok=true collapsed=false · compiled=false test-passed=false (+0.9s)
    does not compile: … air_quality.cpp:33:20: error: use of undeclared identifier 'rolling_average'
  A/full #2 answered in 20.2s: 502 chars · syntax_ok=true collapsed=false · compiled=true test-passed=true (+3.7s)
  B/bounded #2 refused: … Content contains 8194 tokens, which exceeds the maximum allowed context size of 8192.
  A/full #3 refused: … Content contains 8194 tokens … 8192.
  B/bounded #3 answered in 26.8s: 3494 chars · syntax_ok=true collapsed=false · compiled=false test-passed=false (+1.8s)
    does not compile: … air_quality.cpp:57:20: error: no member named 'run' in namespace 'rolling_average';
                      did you mean 'rolling_average::RollingAverage::run'?
A/full      calls=2 … refused=1 … gold-standard: compiled=2/2 test-passed=2/2
B/bounded   calls=2 … refused=1 … gold-standard: compiled=0/2 test-passed=0/2
```

**The two "passes" are dead code.** Both full-request answers declare the class in the **global**
namespace and never implement anything the header lacks:

```cpp
#include "air_quality.hpp"

class AirQuality final : public spire::Actor<messages::Reading> { … };
```

The unit's test includes `<air_quality.hpp>` and builds `air_quality::AirQuality`, whose
constructor and `on_message` are **defined inline in the scaffold's stub header**. A global
`class AirQuality` is a different type that nothing links, so the tree builds and the smoke case
passes while the answer contributes nothing. `compiled && passed` is therefore **necessary and
not sufficient**: it says the answer did not break the tree, not that the answer is the unit.

**The bounded failures are a handful of concrete, quotable mistakes:**

| what the answer wrote | what the compiler said | what the header actually says |
| --- | --- | --- |
| `#pragma once` atop the `.cpp` | `warning: #pragma once in main file` | a source is a translation unit, not a header |
| `namespace air_quality { class AirQuality … }`, no `#include <air_quality.hpp>` | builds — a *second* definition in that TU | the class belongs to the header; the source defines only what is not inline |
| `rolling_average::run()` | `no member named 'run' in namespace 'rolling_average'; did you mean 'rolling_average::RollingAverage::run'?` | `run()` is a **non-static member** of `RollingAverage` |
| `view_->post(…)` | `'spire::ActorRef<…>' is not a pointer; did you mean to use '.'?` | an `ActorRef` is a value |
| `view_.post(…)` | `no member named 'post' in 'spire::ActorRef<…>'` | the method is **`send`** — the header's doc says "Post a message", which is the trap |
| `messages::Report { static_cast<float>(avg) }` | `excess elements in struct initializer` | the design declared no `Report` fields, so the type is empty |
| `auto avg = rolling_average::run(); if (!avg)` | — | `run()` returns `bool`, not an average |

That is not a token-budget problem; it is six facts, and the compiler states each in a line a
retry could act on. The first two are what the bounded request dropped.

**One failure is not the model's: runaway generation.** `B/bounded #2` and `A/full #3` each ran
~3 minutes and were refused at **8194 tokens against the 8192 window**. The bounded prompt is
~2 500 real tokens, so what filled the window was *generation*: `max_tokens` is on the wire and
the bridge runs the framework's defaults, so nothing stops the model. That is the deferred
`GenerationOptions` item, now with a measurement behind it.

**The fixture bounds what can be concluded.** `rolling_average` is an **empty library stub** —
`bool run();` and nothing else — and the PM2.5 spec declares no `messages:`, so `messages::Report`
has no fields. No answer *can* be right; the fixture can only ask "does it compile", which is
exactly what the gate answers.

Still open as of Stage 4b, closed or answered in Stage 5 below: the prompt facts above (include
paths, qualified names), an **out-of-line-definition check** so `passed` means "the answer is the
unit" rather than "the answer did not break the tree", sampling controls
(`GenerationOptions(temperature:)` and a `max_tokens` that stops a runaway generation), a wider
sample, and the same measurement on a smaller unit.

### Stage 5, built (2026-03-12) — the three fixes the diagnosis named

Stage 4b closed with six quotable mistakes and one runaway generation. Each has exactly one
cause, and this stage fixes the causes rather than adding a reminder to the prompt:

| Stage 4b finding | the fix, where |
| --- | --- |
| `rolling_average::run` / `rolling_average::RollingAverage::run` — the wrapped type's qualified name | `qualified_types(header)` reads the class and namespace **out of the wrapped header** and `wrapped_components_section` prints `` `ble` → `ble::Peripheral`, `{instance}.method()` ``; the id no longer predicts the type |
| `view_->post(…)` / `view_.post(…)` — an `ActorRef` is a value, and its method is `send` | the design block's peer line now says `` sends … with `ref.send(message)` `` instead of "posts", and the static tier has a `` `ref.send(…)`, never `ref.post(…)` `` rule |
| `#pragma once` atop the `.cpp`, and a second `class AirQuality` — the *type* mistake | `redeclared_contract(ident, source)` (a third leg beside compile and test), the request's closing section names both structures, and `normalize_filled_cxx` still repairs the include and namespace a fill reverts |
| runaway generation: 8194 tokens against an 8192 window | `spire-afm-bridge` now applies the profile's `max_tokens` and `temperature` as `GenerationOptions(temperature:maximumResponseTokens:)` |
| the retry the plan asked for and nothing performed | one capped second turn: `retry_prompt` appends the gate's own `error:` lines (or the structure's sentence) to the request, and the harness reports `retried: n/m accepted on the second attempt` |

The third leg is the one that matters most, because it is the only check that could have
caught Stage 4b's dead code. `the_compile_gate_judges_the_filled_source` now carries a source
that **compiles and passes** while declaring `class AirQuality` at global scope, and asserts that
`AnswerGate::ok()` is **false** for it: `compiled && passed` is reported as necessary and not
sufficient, and `implemented=` is the column that means "the answer is the unit".

**It was not in the shipping gate when this was written; it is now.** `redeclared_contract` lived in
the harness's `AnswerGate`, not in `CoordinatorComponentModify::host_tests`, which is where the modify
spine decides a change is kept. Stage 7j below wires it there — as a third signal in `CodeObs`, folded
into `reject_round`'s "is it worse" test, so a source that stops being the unit is rolled back and the
refusal sentence is what the retry is given. What that changes for a *user's* edit is stated there,
with its own controls.

Stage 5 was built with offline controls only; the run that says whether the fixes help is the
same command as Stage 3, and its numbers are in **Stage 5, measured** below:

```text
SPIRE_FILL_PROVIDER=apple_foundation_models SPIRE_FILL_URL=$PWD/tools/afm-bridge/spire-afm-bridge \
SPIRE_FILL_ANSWER_DIR=/tmp/spire-fill-answers SPIRE_FILL_RUNS=3 \
  cargo test -p spire-esp32 --test small_model_fill_live_measurement -- --ignored --nocapture
```

`$PWD` because the path is absolute in the profile and a wrong one fails every request with
`cannot run the local helper` — which the first attempt at this run did. Clear
`SPIRE_FILL_ANSWER_DIR` first: the harness writes beside the previous run's bytes, so a stale
`*.refused.txt` reads as this run's.

**What the run has to show, to count as progress:** `implemented=` above zero on the bounded
arm. `compiled=` rising while `implemented=` stays at zero would mean the gate learned to accept
dead code, which is the failure Stage 4b found — so the report prints all three columns in that
order, and the first gate failure names whichever leg refused.

**The fixture still bounds the conclusion.** `rolling_average` is `bool run();` and nothing else,
and the PM2.5 spec declares no `messages:`, so `messages::Report` is empty and no answer *can* be
complete: the ceiling is the `measured=` it reaches, not a number it should reach. The honest next
fixture is a wrapped library that returns something, and a spec that declares one message field.

### Stage 5, measured (2026-03-12) — the third leg earns its place, the sentences do not

```text
A/full      calls=1 prompt=0 completion=0 first-pass-syntax=1/1 collapsed=0 repeatable=false
            refused=2 (… Content contains 8193 tokens, which exceeds the maximum allowed context size of 8192.)
            gold-standard: compiled=1/1 test-passed=1/1 implemented=0/1
            first gate failure: not the unit: it does not `#include <air_quality.hpp>` …
B/bounded   calls=3 prompt=0 completion=0 first-pass-syntax=3/3 collapsed=0 repeatable=false
            gold-standard: compiled=0/3 test-passed=0/3 implemented=0/3
            retried: 0/3 accepted on the second attempt
            first gate failure: does not compile: …:7:7: error: redefinition of 'AirQuality'
```

`implemented=` did **not** clear zero, so by the criterion above this run is not progress — but
every one of its columns says something the Stage 3 report could not, and none of them is "the
facts were still wrong".

- **The third leg is the only check that spoke, and it caught the exact Stage 4b crime.** `A/full
  #1` is that answer: `#pragma once`, `<actor.hpp>`, `namespace air_quality {`, the whole `class
  AirQuality` and a `TODO … (void)message;`, written into the `.cpp` with no
  `#include <air_quality.hpp>` anywhere. It `compiled=true test-passed=true` because the unit's
  test builds the *header's* class while the compiler builds this second one, and it reads
  `implemented=false` for the only reason that matters. The Stage 3 report would have shown
  `compiled=1/1 test-passed=1/1` and called it a good answer.
- **The prompt facts took effect; the structure survived them.** All three bounded answers now
  `#include <air_quality.hpp>` (Stage 4b's include-path mistake is gone) and call
  `rolling_average::RollingAverage` and `view_.send(...)` (the qualified-name and `post` mistakes
  are gone) — and then declare `class AirQuality` *under* their own include, which is a hard
  `error: redefinition of 'AirQuality'`. Correct facts turned a silent wrong answer into a loud
  one: `compiled` went 2/3 → 0/3 and `implemented` stayed 0/3. That is the measurement becoming
  honest, not the model becoming better.
- **The retry does not repair the structure — it hides it.** All three retries came back
  `compiled=true test-passed=true` and still re-declared: told not to, the model moved the class
  to global scope and dropped the `namespace air_quality {` (`b-bounded-1.retry.cpp`), so the
  redefinition error vanished and the answer returned to green-and-dead. `retried: 0/3`. A refusal
  appended to a request is one more sentence, and a sentence is what the model already ignored.
- **But the retry did fix the *content*.** `b-bounded-1` invented `rollingaverage.value()` (the stub
  declares `bool run();` and nothing else), built the component as a local inside the handler — so
  the average would reset on every message — and sent `messages::Report{that value}`. Both retries
  dropped the invented call, held the component as a **member** (state survives the message), and
  sent `messages::Report()` — the only value an empty struct admits. So a sentence about *what the
  code does* lands, and a sentence about *what the file looks like* does not. That splits the work
  cleanly, and it is the reason the next step below is a transformer rather than a bigger prompt:
  content is a second turn's job, structure is the tool's.
- **The full arm no longer fits the window at all.** Two of three *identical* requests were
  refused before the model ran: `Content contains 8193 tokens … 8192`. The local estimate said
  6840 because `estimate_tokens` is chars/4 and C++ tokenizes ~20% denser, so the full request sits
  within one token of the ceiling and whether it is sent at all is a coin flip. Applying
  `max_tokens` did not cause this — the window did — and it is the strongest argument the bounded
  request has: at 2364 estimated tokens it is nowhere near the edge.
- **Still not repeatable** (`repeatable=false`, both arms), and `syntax_ok=3/3` beside
  `compiled=0/3` restates the standing fact that tree-sitter is a floor.

**So the next fix is mechanical, not rhetorical.** A request sentence is a fact the model may
ignore; the structure has to be repaired in code, the way `normalize_filled_cxx` already repairs a
reverted include and namespace. Two changes, in this order:

1. **Fold an inline class into out-of-line definitions.** When a fill's source defines the unit's
   own class, keep its member *bodies* and re-emit them as `Ret AirQuality::method(args) {…}`
   against the header's declarations; refuse, naming the member, only if it declares state the
   header does not (`rollingaverage_` in `b-bounded-1.retry.cpp` is that case). The kept answers in
   `SPIRE_FILL_ANSWER_DIR` are this transformer's fixtures: three failures and three retries, one
   of each structure.
2. **Ask for a structure, not a rule.** A skeleton of the whole expected file — licence line, the one
   include, `namespace air_quality {`, the out-of-line definitions with empty bodies, the closing
   brace — is what a small model copies. "Do not re-declare the class" is what it ignored three
   times out of three, and what it ignored again when the retry repeated it.

### Stage 6, measured (2026-04-12) — the fold works, and it found a deeper wound

**What was built.** `fold_inline_class(ident, header, source)` in `idf_projects.rs`, beside
`redeclared_contract`: when a fill's source declares the unit's own class, its member *bodies* are
re-emitted as `Ret AirQuality::method(args) {…}` under `namespace <unit>`, with the answer's other
`#include`s carried over and its `#pragma once`/class dropped. It moves what the header only declares
and refuses the rest, and each refusal is a finding rather than a fallback:

| the answer | the fold |
| --- | --- |
| a member function with a body | moved, verbatim but for the `override`/`final` an out-of-line definition may not repeat |
| a member the **header already defines** (the constructor, with its initializer list) | dropped: the header's copy stands, and a second one is a redefinition |
| state the header does not declare (`rollingaverage_`) | refused, naming the member **and the members the header does declare**: the header is the contract, and a guessed member list is what compiles and lies |
| a body that does no work (`(void)message;`) | refused: folding it would pass the gate on an answer that implements nothing |
| a class that is not the unit's (`struct AbortOnStart`) | refused, naming both classes: re-emitting its members as `AirQuality::…` would be a rename, not a move |
| no class at all (`#pragma once` and an include) | refused: the repair there is a deletion, and a fold that deleted would call an empty answer green |

It runs inside the harness's `gate_answer` only — not in the production `normalize_filled_cxx` path
— so the measurement judges the folded tree and reports `folded=yes` / `folded=refused (…)` beside
`implemented=`, and `Tally` prints `fold: folded=N refused=M` with the first refusal. Nothing is
hidden inside the `implemented=` column.

**The deeper wound it found.** The first end-to-end run of the fold failed with
`error: redefinition of 'AirQuality' … previous definition is here: include/air_quality.hpp:54`. The
scaffold's **actor header defined the whole unit**: the constructor (with its initializer list) and
`on_message`, with a `TODO … (void)message;` body. `src/<ident>.cpp` was a compile check —
`unit_source`'s own doc said so ("most of it lives in the header … this file is the header's compile
check"). So for an actor, "the source is the unit" was **not a prompt sentence the model ignored; it
was impossible**: any out-of-line definition of `on_message` was a redefinition of the header's, and
`implemented=` could not clear zero for *any* answer, with or without the fold. Stage 5's 0/6 is
explained by that, not only by the structure failures — and the scaffold contradicted the prompt it
ships (`idf_projects.rs:9597`: "a constructor's *body*, the body of `on_message`, goes in
`components/{ident}/src/{ident}.cpp`").

**The fix, in the scaffold.** An actor's `on_message` is now declared in the header and **defined in
the source** (`actor_unit_header` → `void on_message(…) override;`, `unit_source` → the `TODO` body),
so a freshly scaffolded application still builds and its host test still passes, and a fill now has
one place to write the one thing the design has not written. Stages keep their `TODO` in the header,
for a mechanical reason that is not a preference: a stage's behaviour is a member lambda, and a
lambda's body can only be written where the lambda is. That asymmetry is documented on `unit_source`.

**The measurement — the six Stage 5 answers, replayed through the folded gate** (offline: the bytes
the model produced, on the real scaffold, through the real `ctest`; no new model call, so
`repeatable=` is *not* re-measured here):

```text
a-full-1.cpp          folded=refused (on_message's body is still a TODO)    compiled=0  implemented=0
b-bounded-1.cpp       folded=yes                                           compiled=0  implemented=0
                      …: error: no member named 'value' in 'rolling_average::RollingAverage'
b-bounded-2.cpp       folded=yes                                           compiled=1  test-passed=1  implemented=1
b-bounded-3.cpp       folded=refused (declares the state `rollingaverage_`) compiled=0  implemented=0
b-bounded-*.retry.cpp folded=refused (declares the state `rollingaverage_`) compiled=0  implemented=0
```

Against the pre-registered rule — *"fold moves 0/3 → ≥2/3 pass is success"* — this is **not a
success by the letter**: the fold moved **2/3** first-attempt bounded answers into the right structure,
and **1/3** then cleared `implemented=`. But it is the first run in four stages in which
`implemented=` is not zero, and the reason is now precise:

- **The fold is correct.** `b-bounded-2` writes `rolling_average::RollingAverage rollingaverage;
  … rollingaverage.run(); … view_.send(messages::Report());` inside a class; the fold moves that body
  into `void AirQuality::on_message(…)`, leaves the header's constructor alone, and the unit's own
  host test passes. Before, the same answer was `compiled=0/3` — `error: redefinition of
  'AirQuality'`. The fold's output *is* the file the prompt asked for, and it is now the file the
  scaffold accepts.
- **`b-bounded-1` fails on content, not structure**: `rollingaverage.value()` — a member the stub
  `rolling_average.hpp` does not have (`bool run();`). That is the degenerate fixture, and it now
  costs exactly one answer instead of all of them.
- **`b-bounded-3` and all three retries fail on *state***: they declare
  `rolling_average::RollingAverage rollingaverage_;` as a member, which the header does not. That is
  the largest gap left (4 of 6 answers), and it is not a fold problem — the fold refuses precisely
  because it cannot answer "which members does the unit have?" from a header that never mentions the
  component the unit wraps. **The next fix is the actor header's member list**: a unit with a `uses:`
  library component should be scaffolded with a member for it, so "hold the thing you wrap" is
  already true of the contract and a fill only has to use it.
- **`a-full-1` still implements nothing** — a `TODO` body and no `#include` of its own header. The
  fold refuses rather than converting an empty body into a green test, which is the property that
  made it worth building.

So the answer to the experiment's question is: **a small model does not fill a component by being
asked, but a mechanical fold plus a scaffold that actually splits contract from code makes a model's
answer *fillable* — 0/6 → 1/6 implemented on the same bytes, with every remaining failure attributable
to a named cause rather than to "the structure again".** The fold is kept: it is what makes those causes
visible, and it is the difference between "the model cannot" and "nothing could".

**What was deliberately not done.** The plan's second Day-2 item — a real `rolling_average.hpp`
(`push`/`average`) and a one-field `messages:` block — was left alone. The six kept answers are the
sample this measurement is taken on, and changing the fixture under them would make the before/after
incomparable for the sake of a number that no longer bounds the result: `b-bounded-2` compiles and
passes against the shallow stub, so the ceiling is not the stub. What the stub does bound is
*meaning* — `bool run()` is a component that computes nothing — and that is a separate problem from
"can the model fill a unit", which is the question this experiment was for. The degenerate fixture
is still degenerate; it is now known not to be what stopped the fill.

### Stage 7, built (2026-04-12) — "hold what you wrap" is the contract's job

**The cause Stage 6 named, closed where it lives.** Four of six bounded answers declared
`rolling_average::RollingAverage rollingaverage_;` **inside a class** and were refused for state
the header did not have. The fold was right to refuse: it cannot answer "which members does this
unit have?" from a header that never mentions the component the unit wraps. So the header now
says it:

```cpp
#include <messages.hpp>
#include <rolling_average.hpp>
...
///  * it **holds** what it wraps: `rolling_average_`. A **member of this class**, never a local in
///    the handler — the sentence above is about what survives between messages, and an
///    algorithm constructed per message is not state. The member's own line below names its
///    class, and the calls on it are that class's header's;
class AirQuality final : public spire::Actor<messages::Reading> {
...
private:
    /// The `view` peer, handed over at `spawn`.
    spire::ActorRef<messages::Report> view_;
    /// The `rolling_average` this actor wraps — **held, not fetched**: one member for the actor's
    /// whole life, which is what makes it the state the design's sentence describes.
    rolling_average::RollingAverage rolling_average_;
};
```

**The type is the design's to state — and the library's to answer.** `type:` on a component unit
(`"type": "rolling_average::RollingAverage"`), validated as namespace-qualified and refused on
anything that is not a component. The alternative — predicting `{id}::{Type(id)}` — is what the
tool does for the components *it* scaffolds, and it is wrong for a library's own: `ble` declares
`Peripheral`, and `type_name("ble")` says `Ble`, which is the invention the Stage 4b answers
already recorded. A guessed member is a header that does not compile, so a component whose type
the design does not state gets **no** member, and the class doc says so with the remedy
(`type: <namespace>::<Class>`) instead of leaving a silence that reads like "wraps nothing". Where
the type *is* stated, the member is emitted, the include is emitted, and the TODO tells the fill
where its calls go.

A **composed** design almost never states it — the model wrote `uses: [rolling_average]` and the
class is in a file it was not asked to open — so the second half is
`reconcile_types_with_library(root, spec)`, beside `reconcile_sources_with_library`: for every
**held** library component whose `type` is unstated, it reads the class out of
`components/<id>/include/*.hpp` (`qualified_types`, the same reader the fill prompt uses) and sets
it, reporting the sentence a person can act on. Unambiguous only: one class is the answer, several
and the one named for the component wins (`rolling_average` → `RollingAverage`), and `ble`'s
`Peripheral`/`Uuid` pair with no match stays unstated — a guess is the one outcome worse than a
gap. The pure rule is `application_spec::reconcile_types` (a closure in, so it is testable without
a tree, like `component_plan`'s `has`); the library is resolved from the same
`set(SPIRE_LIBRARY_DIR …)` line `cmake` reads, exactly as the `source` pass does.

**The prompt follows the header, instead of contradicting it.** Stage 5's prompt said *"declare
one (`rolling_average::RollingAverage rollingaverage;`)"* — which a `.cpp` cannot do, and which is
exactly the member the fold refused; a second rule said a needed member "belongs in the header in
the same change", which a source-only fill also cannot do. Both are gone: the bounded request now
**quotes the header's data members** (`data_members(header)` — read with the token scanner, so
prose is not a declaration) and says the source may name only those and cannot declare one. The
fold's refusal names them too, so a retry is given the repair (`the members it does declare are
…`) rather than only the mistake.

**What is measured.** The gate has a new control, `HELD_STATE_FILL` — the Stage 5 structure exactly, with
the header's own member name — and it must `folded=yes`, `compiled=1`, `test-passed=1`,
`implemented=1`; `FOLDABLE_FILL` now *calls* the held member (`rolling_average_.run()`), so the fold's
output is judged against a body that uses the contract rather than one that ignores it; and
`MECHANICAL_FILL` is the live model's own bytes (below), which must land through the seam's repair with
no fold at all. All three run offline, on the real scaffold, through the real `cmake`/`ctest` — the
link includes the library's own `rolling_average.cpp`, so "the member exists" is a compiler's verdict
rather than a string comparison. On the scaffolding side the controls are
`an_actor_holds_the_component_it_wraps` (member, include, doc, TODO, and the unstated case),
`the_wrapped_components_class_is_read_from_the_library` (one class, no class, and `ble`'s ambiguity)
and `a_components_type_is_qualified_and_only_a_component_states_one`.

### Stage 7, measured (2026-04-12) — the bounded fill lands, twice, on identical bytes

The same command as Stages 3–6, `SPIRE_FILL_RUNS=2` — two samples per arm, on the same fixture:

```text
SPIRE_APP_NAME=spire-esp32 SPIRE_FILL_PROVIDER=apple_foundation_models \
SPIRE_FILL_URL=$PWD/tools/afm-bridge/spire-afm-bridge SPIRE_FILL_RUNS=2 \
  cargo test -p spire-esp32 --test small_model_fill_live_measurement -- --ignored --nocapture
```

```text
A/full      calls=0 ... repeatable=false
            refused=2 (the on-device model: Content contains 8193 tokens, which exceeds 8192)
B/bounded   calls=2 ... first-pass-syntax=2/2 collapsed=0 repeatable=true
            gold-standard: compiled=2/2 test-passed=2/2 implemented=2/2
            fold: folded=0 refused=0 normalised=2
```

**`implemented=2/2`, and the two samples are byte-identical.** What the model wrote, both times:

```cpp
#include <rolling_average.hpp>

void AirQuality::on_message(const messages::Reading& message) {
    rolling_average_.run();
    view_.send(messages::Report());
}
```

That is the thing this stage was for. The class is **not** repeated — the instruction that the answer is
`src/air_quality.cpp` and the header is already written is what the six Stage 5 answers never got — and
the state it uses is the member the header declares, `rolling_average_`, with the method that member's
class actually has. `view_.send(...)`, not `post`. Nothing was invented; `repeatable=true` is the first
time the bounded arm has produced the same answer twice.

**What it still gets wrong is mechanical, and the seam already had a place for it.** Three defects, one
answer each: the wrapped component's include instead of the unit's own, no `namespace air_quality`
around the definitions, and (`override`, in the first run's samples) a class-body specifier carried onto
an out-of-line definition — `error: 'override' specifier is not allowed outside a class definition`.
`normalize_filled_cxx` grows a `components/<id>/src/` repair for exactly those three
(`repair_unit_source`: its own header, the specifier off a definition, the namespace around it), and
nothing more: the *content* is not its business, which is why the first run's other sample — the retry
that called `rolling_average_.run(message)`, a parameter the header's `run()` does not take — stays
refused. The gate now runs the seam's normalizer before the fold, because a gate fed the raw reply
measures bytes that never reach the tree; `normalised=` is reported beside `folded=` for the same reason
the fold is: an answer that lands through a repair is not an answer that arrived.

**The full request no longer fits the device, and that is now the honest reading of it.** `A/full` was
refused **2/2** — 8193 tokens against an 8192 window — where Stage 5's full arm answered. The header
grew by the held member, its include, and the class-doc bullet that explains them, and that is the last
few dozen tokens of a request already at the edge. The bounded request is 2858 estimated tokens and does
not come close. So on this model the bounded request is the only one that can be asked at all, which is
the Stage 1 claim arriving as a fact rather than a preference — though *shipped* was the wrong word for
it, and Stage 7f is the correction: the **harness** sends `unit_fill_request`, and the **product** sends
`unit_edit_request` (`component_edit_request`'s unit branch), so what the device refuses is still what a
project fill is asked for.

**Not done, on purpose.** The fixture stays shallow (`bool run()`), for the comparability reason Stage 6
gives, and the `value()` failure in `b-bounded-1` is still the fixture's, not the model's. The stage's
half of this contract was one of these too and no longer is — Stage 7b, below.

### Stage 7b, built (2026-04-12) — the same contract on the stage side

**What Stage 7 left out, and why it could not wait any longer.** A stage's header was ports and nothing
else, so the one thing a stage is *for* beyond moving a value — keeping something between values — had
nowhere to live. A fill handed that header has exactly one legal place for state (the port's lambda's
local) and that lambda is created and destroyed once per pushed value, so an "average" written there
averages exactly one reading and compiles. The actor got a member because four answers were refused for
wanting one; a stage's version fails silently instead, which is why it is the worse half.

`stage_unit_header` now takes the `application` and resolves the components the stage `uses` through the
**actor's own two functions** — `unit_held_components` and `unit_unnameable_components` — because it is
one question in both: which of the design's `uses` names a class this header can declare. Same member
name (`<id>_`), same include, same `private:` section, same remedy when the design states no `type`:

```cpp
#include <messages.hpp>
#include <esp_dl.hpp>

///  * the component it wraps stays framework-agnostic: a device or an algorithm knows no port.
///  * it **holds** what it wraps: `esp_dl_`. A **member of this class**, never a local in
///    a port's body — the sentence above is about what survives between pushes, and an
///    algorithm constructed per push is not state. The member's own line below names its
///    class, and the calls on it are that class's header's;
///
/// TODO: the behaviour — what this stage does with what it pulls, and what it pushes on. …
/// The calls on what this stage holds — `esp_dl_` — go in the **in-port's body**
/// (`in_tensors`'s lambda), in exactly the terms the component's own header states. …
class Detector final {
public:
    ramen::Pushable<messages::Tensors> in_tensors = [](const messages::Tensors& tensors) { … };
    ramen::Pusher<messages::Detections> out_detections{};

private:
    /// The `esp_dl` this stage wraps — **held, not fetched**: one member for the
    /// stage's whole life, which is what makes it the state the design's sentence describes.
    esp_dl::Inference esp_dl_;
};
```

**One copy of the rule, two sets of words.** The bullet, the include and the member are emitted by
`holds_bullet`, `held_includes` and `held_component_members`, which the actor's header calls too — the
rule is the same contract on both sides of the framework axis, and a second copy would be free to drift
from it. What genuinely differs is the *wording*, and it is data rather than a fork: `ACTOR_HOLDS` says
`the handler` / `between messages` / `per message`, `STAGE_HOLDS` says `a port's body` / `between
pushes` / `per push`. The actor's header is byte-identical through the extraction — the Stage 7
controls, `an_actor_holds_the_component_it_wraps` included, pass unmodified.

**A source stage has no in-port to put the calls in**, and the TODO says that rather than pointing at a
body that is not there: *"…have no in-port to go in: this stage only pushes, so nothing in this class is
called by the chain yet. The member is where the work will live, and what calls it is `main/`, which owns
whatever drives a source stage."* That is the seam's rule about a stated gap, applied to the structure
instead of the content.

**The control** is `a_stage_holds_the_component_it_wraps`, on the ramen example with `esp_dl` stated as
`existing` + `type: esp_dl::Inference`: the include, the member, the doc bullet, the body the calls go
in, the member read back through `data_members` (so the prompt and the fold see it), the stage's own
words and not the actor's, the source-stage TODO, a stage that wraps nothing gaining neither include nor
member and keeping its old TODO, and the unstated-type note with its remedy. And it **compiles the whole
scaffolded ramen application's host tests** on this machine, against a stub `esp_dl.hpp`, because a member
after a public port lambda is exactly the kind of addition that can be right in a string and wrong in C++ —
`compile_scaffolded_cxx` gained one `-I` (`framework/ramen/include`) so a stage's header can be read by a
compiler at all, which is what `ramen.hpp` had been missing. The example itself is untouched: `esp_dl` is
`published`, which `used_components` skips (a managed dependency is not a component this scaffold can
include), so `INSECT_TRAP`'s stages are unchanged and its gate arms still measure what they measured.

**Still not done when 7b shipped, and now named where it is.** A stage that `uses` a **driver** got
nothing: a driver is reached through a bus handle, and `main/` does not construct stages — it wires
ports — so there is no call site to hand one over at. That is *"a stage holds the device it reads"*, and
closing it moves the construction of stages into `main/`, which is a bigger claim than a header's member
list. Stage 7c, below, makes exactly that claim.

### Stage 7c, built (2026-04-12) — a stage holds the device it reads, and `main/` is the design's wiring

**The half Stage 7b named and could not finish.** A stage that `uses` a **driver** got nothing from its
header, and the gap fails in the other direction from Stage 7b's: a fill that needs the sensor finds no
member to call, so it writes the one thing the header does allow — a local — and builds the driver inside
the port lambda, which is a bus opened per pushed value. Both halves of that are the scaffold's now.

**A driver is a constructor parameter, never an address.** The handle is the type the driver's own header
declares, the pins and the address are the application's (`board::kSen66Address`), and the driver is built
from the handle where the unit is built:

```cpp
#include <sen66.hpp>

#include <optional>
…
///  * it **holds the device it reads**: `sen66_` — a **member of this class**, built once from the
///    handle `main/` opened for it, so every value the chain pushes is read through the same driver;
///    a driver is a protocol and knows no port, so what it is asked to do is its own header's;
///
/// The calls on the device this stage reads — `sen66` is built from the handle `main/` passed —
/// have no in-port to go in: this stage only pushes, …
class Read final {
public:
    /// Constructed with what `main/` opened for it: a stage is **wired**, not spawned, and a
    /// driver is handed an open handle rather than an address it could not use.
    /// It takes the **open bus handle** for `sen66` — the driver this stage wraps.
    /// A driver takes the handle and knows no address, so `main/` opens the bus, adds the
    /// part at `board::kSen66Address`, and passes what comes back to the stage's constructor.
    Read(sen66::BusHandle sen66_handle) : sen66_handle_(sen66_handle) {
        // The driver is built from the handle `main/` passed: the bus was opened there
        // and the part was added at the address in `main/board.hpp`.
        sen66_.emplace(sen66_handle_);
    }

    /// The value this stage **pushes**: `Readings`.
    ramen::Pusher<messages::Readings> out_readings{};

private:
    /// The open bus handle `main/` passed when it constructed this stage.
    sen66::BusHandle sen66_handle_;
    /// The `sen66` driver, built from the handle above — a driver is non-copyable
    /// and has no handle until the bus is open, so it is held here by `std::optional`.
    std::optional<sen66::Sen66> sen66_;
};
```

The driver is a `std::optional` because it is **non-copyable** and has no handle until the bus is open, so
it is `emplace`d into rather than assigned to — and a handle that is still a placeholder leaves a null
device rather than no member at all. A **medium** takes the mount point (`const char*`) instead: `SdCard`
declares no `BusHandle`, so a `BusHandle` parameter there would be one of a type that does not exist.

**Nothing about the rule is written twice.** Everything the actor's header did for its devices is a helper
both headers call — `device_constructor_params`, `device_constructor_inits`, `device_doc_lines`,
`device_member_declarations`, `device_build`, `device_built_from`, `device_includes` — so an actor's header
and a stage's cannot disagree about the same fact. What genuinely differs is the name of the call site that
hands the handle over, and that is data: `DeviceWording { role, passed, passes_to, takes, hold_verb }`,
with `ACTOR_DEVICES` saying ``at `spawn` `` / ``here at `spawn` `` / `It also takes` / `wraps`, and
`STAGE_DEVICES` saying `when it constructed this stage` / `to the stage's constructor` / `It takes` /
`reads`. The actor's `main/` and headers are **byte-identical** through the extraction — the Stage 7
controls, `an_actor_holds_the_component_it_wraps` and
`the_scaffolded_wiring_spawns_each_actor_with_the_constructor_its_header_declares` included, pass
unmodified — which is the same claim Stage 7b made for `holds`.

**`main/main.cpp` is generated, not filled.** The one file in the project that `main/` used to leave to a
model is the one file that is *purely* the design's: every stage it constructs comes from `units`, every
argument from that stage's `uses`, every line of the chain from `wiring`. `ramen_main` writes it — the
includes (the shared types, each stage's header, each driver's, `board.hpp` when a board fact is stated,
no FreeRTOS at all — until Stage 7i added `<task.hpp>` for the pump), the board facts with their call site
named `the stage constructions below`, one construction per stage in the design's order, and then one `>>`
per edge, in the design's order:

```cpp
    // **The stages.** One object per stage, constructed before anything is wired: `>>` links two
    // objects that already exist, and a chain is pumped from outside it. …
    read::Read read{sen66_handle};
    smooth::Smooth smooth{sen66_handle};
    show::Show show;

    // **The chain.** One line per edge the design states, in the order it states them. …
    read.out_readings >> smooth.in_readings;
    smooth.out_smoothed >> show.in_smoothed;

    // **Nothing drives the chain yet.** What pushes into the chain is the one thing the design does
    // not state: a timer, a task, or a read of the device belongs in this function, driving the
    // source stage (`read`).
    //
    // Pushing is synchronous: by the time the call returns, every stage downstream has run.
    ESP_LOGI(kTag, "the chain is wired and nothing drives it yet");
```

**An edge the two headers cannot express is a `TODO`, not a `>>`.** A design can state `read -> show` where
`read` pushes `Readings` and `show` pulls `Smoothed`; written as `>>` that is a compile error in a file the
person has not touched. It is written as what it is — *"`read -> show` names no value: `read` pushes
`Readings` and `show` pulls `Smoothed`, so the two ports are not the same type. One of the two is the wrong
value; nothing is wired here until the design says which"* — and the stage it names is still constructed,
marked `[[maybe_unused]]`, because nothing in the file reads it. That marking is derived from the `>>`s
actually written, not from the edges the design states: a stage whose only edge failed to wire is as unused
as one no edge names, and a bare named local is a warning in a build that may treat warnings as errors.

**What is left is the one thing the design does not state**, and the file says so instead of inventing a
loop: a ramen chain runs on whoever pushes into it, and a source stage's pump — a timer, a task, or a read
of the device — is the fill's. So `app_main` ends at the wiring, and returns: nothing is running that the
task would have to stay alive for. (A design with no source stage gets the other sentence: *"no stage here
is a source, so every value enters from outside this function"*.) The template's paragraph about **spawns**
is likewise rewritten to the chain's — a stage is not spawned, and a sentence that says it is would be a
false sentence in a file the fill reads as the truth about its own structure. *(Stage 7i replaced this
paragraph with the pump itself — a design that states a period, or a source stage at all, now gets a loop
`main/` runs, and `app_main` parks instead of returning. The sample above is what 7c wrote, kept because it
is what 7e and 7i were measured against.)*

**The controls.** `a_stage_holds_the_device_it_reads` reads the header the chain's `read` stage gets: the
driver's include, `<optional>`, the constructor with its handle parameter and its member initialiser, the
`emplace`, the class doc's bullet naming the member, the address in the constructor's doc, the source-stage
TODO (*"have no in-port to go in"*), the data members read back through `data_members` (so the prompt and
the fold see the same list the class declares), `smooth`'s calls landing in `in_readings`'s lambda, `show`
keeping a header that gained no `private:` section — and then the whole ramen application's **host tests
compiled**, which is the call site's half of the claim: the test constructs
`read::Read stage{sen66_handle}` from a value-initialised `sen66::BusHandle`, exactly as `main/` constructs
it from an open one. `a_ramen_chain_is_wired_the_way_the_design_states_it` reads `main/main.cpp`: both
constructions with the handle their constructors declare, both `>>` in the design's order, no
`scheduler.spawn` and no spawns paragraph, the chain paragraph in its place, the tail naming the source
stage, and then the file through `-fsyntax-only` against a stub `sen66.hpp` — one compile that holds every
argument list to the constructor beside it and every `>>` to the two port types, in a chain of three stages
no test had ever written down.

`data_members` gained braced declarations on the way, because a port is one: `ramen::Pusher<T> out{};` ends
at its `}`, so the member's name is the token before that `{` and not the last token of the body. Without
that, a stage's own out-port was invisible to the reader the prompt and the fold share — the one place a
fill looks to find what it may call.

**Still not done, and now named where it is.** A stage that reads a device now has a **constructor**, so
anything outside `main/` that constructs one has to be updated with it. And a chain is still not **pumped**:
what pushes into a source stage is the fill's, so a ramen application is not a running program until that
one function is written.

The other clause that stood here was wrong, and Stage 7d below is the correction: a design that states a
**driver the library does not ship** used to get *nothing* — no include, no member, no sentence — rather than
an `#include` with no header to find.

### Stage 7d, built (2026-04-12) — a driver the library has not written is named, not skipped

**What Stage 7c's own reading of `unit_devices` hid.** The function drops a `uses` naming a driver the
library does not carry as `existing`, and it is right to: there is no header to include, no `BusHandle` to
type a parameter after, no class to declare a member of. But the *header* then said nothing at all, and a
class doc that lists what a unit wraps reads as complete: a unit that names `sen66` and mentions it nowhere
looks like a unit that reads no device. That is Stage 7b's defect in the other direction — the header is not
merely unhelpful, it is a **false statement by omission** — and the fill, reading `TODO: the behaviour`,
writes `auto sensor = sen66::Sen66(bus);` inside the port lambda: a device per value, and a header that
contradicts it nowhere.

**One decision, two readers.** `unit_devices` is now a thin reader of `unit_device_decisions`, which returns
`(&str, Result<DeviceHandle, DeviceGap>)` per `uses`; `unit_devices` takes the `Ok` and
`unit_unheld_devices` takes the `Err`. The gap is an enum, not a `bool`, because each cause has a different
repair and one sentence cannot carry three:

| `DeviceGap` | when | the one repair |
| --- | --- | --- |
| `Unwritten` | `source: stub` (or unstated) | write the driver, state `source: existing` |
| `Published` | `source: published` | reach it through the component that owns the seam |
| `NoBus` | no bus and no mount point | state `bus:` for it |

`NoBus` is unreachable through `validate` — a driver with no bus is refused at the design's door — and is
kept because `unit_devices` drops such a driver for the same reason, so the answer has to exist for a design
that reached the scaffold unvalidated. It is the only arm whose control mutates a parsed design instead of
parsing one.

**Said in three places, from one function.** `unheld_device_bullets` writes the class-doc bullet, and both
headers call it — the actor's after its `holds` bullet, the stage's after its *holds the device it reads* one
— with `DeviceWording`'s `role` the only word that differs, so the two sides of the framework axis cannot
disagree about the same design. The bullet predicts **nothing**: no filename, no handle type, no class name,
because for an unwritten driver all three are the fill's to choose (`ble` declaring `Peripheral` where the id
says `ble` is the answer that taught that rule). The third place is the bounded fill's prompt, which gained
`## The devices this unit reads and **no member holds** — do not declare one`: the model that would otherwise
write the device as a local is told the reason and the prohibition, in the section where it previously read
nothing.

```
///  * it also **reads `sen66`**, and **nothing here holds it**: the library has not written
///    that driver yet, so there is no header to include and no handle type to take. Write
///    the driver, state `source: existing` for `sen66` in the composition, and the handle,
///    the member and this stage's constructor appear — until then the calls on the part
///    have no member to go to;
```

**The controls.** `a_driver_the_library_has_not_written_is_named_where_its_member_would_be` reads the
`read` stage of the ramen chain with `sen66` set to `stub`: the bullet, the repair, and then the absence of
every name a prediction would have added — `#include <sen66.hpp>`, `<optional>`, `sen66::BusHandle`,
`sen66_`, `private:` — plus `main/main.cpp` constructing `read::Read read;` with no argument and no driver
include. It then reads an **actor**'s header for a unit with the same `uses`, which is the one-rule-two-
headers claim made executable. `a_published_or_bus_less_driver_is_named_with_its_own_repair` covers the other
two reasons, and `a_fill_is_told_which_device_it_cannot_be_handed` the prompt section, with the ordinary case
(a driver the library carries) asserted unchanged: the section that says *the device handles `main/` passes*,
and no second section after it. The three tests are additions only — every earlier control, the actor
byte-identity pair included, passes untouched, because no fixture that reaches the scaffold had a gap before
this.

**Still not done.** The gap is *named*, not closed: a stage that reads a driver the library has not written
still cannot hold it, so the fill's calls on the part have nowhere to go until the driver exists and the
composition says so. And the pump is still the fill's — see Stage 7c. *(Stage 7i, below, closes it: the
pump is `main/`'s and the design states its period.)*

### Stage 7e, built (2026-04-12) — the pump the file asks for is one the build can include

**A sentence the tree could not keep.** Stage 7c ends a ramen `main.cpp` at the wiring and says why: a
chain runs on whoever pushes into it, what pushes into a source stage is a timer, a task or a read of the
device, and it "belongs in this function". True of the design — it states no clock — and not true of the
**build**. `main/CMakeLists.txt` named `ramen` and the composition, and `ramen` requires nothing at all
(`templates/esp-idf/framework/ramen/CMakeLists.txt` has no `REQUIRES` line: neither framework requires the
other, which `hints.md` states as the one thing that makes them alternatives). So the library's own way
to do what the sentence asks — `spire::Task`, one loop on a task of its own with a stated stack,
`#include <task.hpp>` — resolved to nothing: the fill was told what to write and handed a build that
refused it, with the failure on an include line in the one file it may edit and the repair in a file that
is **structural**.

**One question, two writers.** The paragraph is `ramen_main`'s; the requirement is `requires_block`'s.
Both now ask through one function, `ramen_chain_source`: the stage with an out-port and no in-port, or
`None`. A source stage is exactly what makes a pump possible, and exactly when the `TODO` says *"driving the
source stage (`read`)"* — so a chain whose every stage pulls gets neither the requirement nor that
sentence, and keeps the one it had (*"no stage here is a source, so every value enters from outside this
function"*). Written twice, the two files could disagree, and the disagreement would be precisely a
manifest without `toolkit` under a paragraph naming `spire::Task`.

**Said where it is read.** The generated `main/CMakeLists.txt` carries the reason beside the name rather
than a bare component:

```cmake
    # `toolkit` is named for the **pump**: `spire::Task` (`#include <task.hpp>`) is the one task
    # seam both frameworks share, a chain is driven from this file, and `ramen` does not require it.
    REQUIRES ramen toolkit messages read smooth show sen66
```

and the `TODO` in `main.cpp` names the same seam and the same include — *"A task is `spire::Task` —
`#include <task.hpp>`, and `toolkit` is in this component's `REQUIRES` for exactly that"* — so the file
that asks and the file that permits answer together. The actor side is untouched: its framework is named
as the two components it is (`actors`, and the `toolkit` seam its loops stand on), which is where `toolkit`
was already, and an actors design has nothing to pump.

**The controls.** `the_pump_the_chain_asks_for_is_one_the_build_can_include` reads the chain's
`main/CMakeLists.txt` for `REQUIRES ramen toolkit messages read smooth show sen66` **and** for the sentence
beside it; reads `main.cpp` for the paragraph naming `spire::Task` and `<task.hpp>`; then takes the same
design with its source stage removed (the `read` unit and its edge) and asserts neither appears — the fill
gets the other paragraph there, and a `toolkit` required for a pump that cannot exist would be a dependency
nobody asked for. Last, `PM25_METER` — an actors design — keeps `toolkit` once, for its own reason. (The
control's first version used `INSECT_TRAP` and failed: the insect trap is a ramen chain, so `toolkit`
appeared for the pump. That is the control doing its job, and it is why the actor case is a fixture that
states `framework: actors` rather than one assumed to.) *(Stage 7i is the loop this requirement was for: the
paragraph is gone, `main/` writes the pump, and this control now asserts the `spire::Task` start call rather
than a sentence asking for one.)*

**Still not done.** The pump itself. The scaffold names the seam and does not write the loop: the period,
the stack size and whether the source reads on the task it pushes from are the design's — or the fill's —
and inventing them would be inventing an architecture. A ramen application compiles and links and runs
nothing until that one function is written; what changed is that writing it is now possible in the
library's idiom rather than against its build.

### Stage 7f, built (2026-04-12) — the stage's fill request, read through its own door

**What no test had reached.** Stages 7b–7e all changed what a **stage**'s contract says: the handle its
constructor takes (7c), the class-doc bullet naming a driver the library has not written (7d), the pump its
`main/` names and the manifest that permits it (7e). Every one of them was pinned where the *scaffold*
writes it (`stage_unit_header`, `main/main.cpp`) — and the **request**, the one artefact a model actually
reads, was exercised on an **actor** fixture only. The harness's unit is `air_quality`; the two stage
controls above reach `UnitFillContext` through the private assembler, handing it an empty header and an
empty API section. `unit_fill_request` — the entry point Part A is about — had **no caller in the crate at
all** outside the harness, and had never been asked for a stage.

**The fixture had to be a design that holds together.** `RAMEN_CHAIN` is a scaffold fixture, not a design
`read_application` accepts: two stages `use` the same part (which the scaffold answers with one shared
handle, and `validate` refuses — a resource has one owner) and no board is named (and a resource with no
board is resolved against nothing). A request is assembled from the design **on disk**, so the control
declares `RAMEN_STAGE_CHAIN` — `read` and `show`, one owner for `sen66`, a named board — and the sizes it
measures are **10 353 characters full against 6 814 bounded, 34% smaller** (≈2 588 against ≈1 704
estimated tokens). A smaller ratio than the actor's 69%, for a reason worth writing down: a stage's full
request carries no peer refs, no recording doubles and no registry branch, so there is less prose for the
bounded projection to leave out. The saving is the composition-as-YAML and the framework's rules — the two
things Stage 1 said are not this unit's facts — and nothing else.

**The controls.** `a_stages_fill_request_keeps_the_facts_the_gate_checks` takes the request a stage's fill
is actually sent and pins, in the place the model reads them: where the answer goes
(`Write components/read/src/read.cpp`), the framework (`FRAMEWORK: ramen`), that the **stage**'s rules
reached it and the actor's did not (no `on_message`), the design's reading of this stage (*"pushes:
readings"*, no `pulls`, `uses` → `sen66`), the header with the two facts 7c made it hold —
`sen66::BusHandle sen66_handle` as the constructor's parameter and `sen66_.emplace(` in it — and 7c's
device section beside the header (`sen66` **arrives as** `sen66::BusHandle sen66_handle`). Then the same
chain with `source: stub`, through the same door: 7d's section names the part and forbids declaring one,
and the request holds no `BusHandle` anywhere — the prediction that bullet deliberately does not make. Last,
`unit_fill_request(root, "sen66", Driver, …)` refuses a driver by name, so the door does not answer a
component from a design slice it does not have.

**One word Stage 7 got wrong, said here rather than fixed.** Stage 7's verdict reads *"on this model the
shipped request is the only one that can be asked at all"*. The measurement is right and the word is not:
the harness sends `unit_fill_request`, and the product sends `unit_edit_request` — the unit branch of
`component_edit_request` — so the on-device model, as shipped, is still asked the 8193-token request it
refuses 2/2. Routing the product through the bounded assembler is a **decision about the shipped prompt**,
not a repair: it changes what every provider is sent, cloud included — and cloud is where the full request
is the one that has been measured to work. What it would **not** cost is a control, which is worth saying
because an earlier draft of this paragraph guessed that it would: arm A of the harness and every assertion
on the full request's own words (the composition as YAML, the framework's rules in prose, *"the
constructor's parameters are already fixed by `main/`"*) call `unit_edit_request` **directly**, so they pin
that function rather than the product's routing — and **no test in the tree drives
`component_edit_request` down its unit branch at all**. That absence is the thing to repair before the
routing is decided: a shipped prompt that no control reads is a prompt nothing would notice changing. So
Stage 7's sentence is corrected to say what the tree does, and this stage makes the bounded request's
**stage** half a claim with a test behind it — the half a stage's fill would be sent the day that decision
is taken.

**Still not done.** The pump, unchanged — see Stages 7c and 7e. And the routing: measured request and
shipped request are two different requests, only one of them has been to the model, and the branch that
ships the other had no control on it. That last clause is Stage 7g, below.

### Stage 7g, built (2026-04-12) — the branch the product actually takes

**The door no control knocked on.** 7f found that the request measured and the request shipped are two
different requests. The next move is not to change the shipped one — that is a decision about what every
provider is sent — but to make sure the next person who changes it cannot do it in silence. Here the tree
was empty: `component_edit_request` is the door a project fill goes through, and **nothing in either tree
drove it down its unit branch**. Every assertion on the full request's own words (the composition as YAML,
the framework's rules in prose, *"the constructor's parameters are already fixed by `main/`"*) and arm A of
the measurement harness call `unit_edit_request` **directly** — so they pin that function, not the routing,
and "the request the product sends" was a claim about something no test had ever asked the product to send.

**What is pinned, as it is.** `the_product_still_asks_a_unit_for_the_full_request` builds the 7f chain and,
for the first time, the **library** beside it — a driver has to exist somewhere for the device half to be
asked of anything — and then:

- `component_edit_request(root, "read", …)` equals `unit_edit_request(root, "read", Stage, …)` byte for
  byte: the unit branch is that function and nothing else;
- and it is **not** the bounded request, with the difference named rather than implied: the product's bytes
  carry the composition's `yaml` fence and the bounded ones do not;
- a unit is **not a device**: a reference corpus and a spec's invariants handed to the same door change
  nothing at all, and neither the `## Reference material retrieved for this device` section nor the
  invariant's own sentence appears anywhere in the request. The branch was decided by the **kind**, before
  either was read — which is correct, because what a unit needs is the design, and there is no datasheet to
  quote at it;
- the same door, one tree over, still answers a **driver** from its part's protocol — *"A register read is
  `bus_write_read`"*, and no composition in sight;
- and the framework is still refused **before** the kind is asked. That one has to be asked of the library
  tree, because an application depends on the framework rather than carrying a copy of it — and it is a
  second hole of the same structure: no test asserted this refusal either, so the ordering that makes it
  reachable (`components/ramen` exists, and *then* the name is refused) had nothing holding it.

**Why pin today's answer instead of the better one.** A control that asserts what *should* be true pins the
author's opinion; one that asserts what *is* true makes the next change visible. The plan's verdict on the
shipped request is unfavourable — the on-device model refuses it 2/2 and the bounded one lands twice — so
the routing will change, and when it does this control fails first, naming the one line of behaviour that
moved. It is the ledger entry the routing decision was missing, and 7f's control is its other half: the
facts the alternative would have to carry.

**Still not done.** The routing itself, and the pump — both decisions about the product rather than repairs
to it: one about what every provider is sent, one about where a ramen chain's clock comes from. Neither is
taken here, and neither is cheaper for having been described.

### Stage 7h, taken (2026-04-12) — the product sends the bounded request

**The decision 7f made measurable and 7g made visible.** 7g's control asserted what the product *did* send
— `unit_edit_request`, the full request — on purpose, so the routing change would fail one control by name.
This is that change, and that control now says the opposite: `the_product_asks_a_unit_for_the_bounded_request`
(fn renamed with its claim) reads

- `component_edit_request(root, "read", …)` equals `unit_fill_request(root, "read", Stage, …)` byte for byte;
- and is **not** the full request, whose `yaml` fence the bounded one does not carry — with the size
  difference asserted too, because "smaller" is the whole point and not a side effect;
- a unit is still not a device (a reference corpus and spec invariants change nothing, and neither sentence
  appears), the same door still gives a driver *"A register read is `bus_write_read`"* with no fence, and the
  framework is still refused before the kind is asked. The half of 7g that was about the **branch's structure**
  is unchanged; only the answer it returns is.

**Why it is the right answer, in one line.** The full request is the prompt the on-device model refused
twice out of two while the cloud carried it; the bounded one lands on the same tree, twice. A request the
target device cannot hold is not a prompt — it is a fallback for hardware the product is not running on.

**`unit_edit_request` stays, and stays exactly as it is.** It is no longer anything the product sends, but
it is two things the tree needs: **arm A** of the measurement (`tests/small_model_fill_live_measurement.rs`
assembles both arms from one tree, and a comparison needs both), and the assembler the bounded request is a
*projection of* — so the two cannot drift into two accounts of one unit. Its doc comment says both, and says
that nothing in the product calls it.

**What this cost downstream.** Three controls had pinned sentences only the **full** prompt carries — the
cycle rule's long form, *"never the initialiser alone"*, the host-test-structure rules — and one had pinned the
composition's `yaml` fence for a *unit*. All four now assert the bounded prompt's own words for the same
claims (the projection states the cycle, the member rule and the check in its own sentences), plus the new
fact that the composition as a whole is **not** in a unit's prompt while the **edges that unit is on** are.
That distinction was worth getting wrong once: the first draft asserted the wiring was absent, and the test
said otherwise — `unit_design_block` carries `**wiring** this unit is on`, which is exactly the slice a
stage needs.

**Still not done.** The pump. Everything above is prompt bytes; a chain still runs nowhere.

### Stage 7i, built (2026-04-12) — the pump, and the design states the clock

**The gap, stated as a fact about the file.** 7c's `main/` ends at the wiring with a paragraph saying the
design states no clock, and 7e made the include that paragraph names resolvable. Both were honest, and both
left the product unable to run a ramen chain: a scaffold whose `main/` never calls anything is a
description of a program, not one. What was missing was not code — it was a **field**. A chain is pumped
from outside it, and "how often" is a product decision (a two-minute sample, a frame at camera rate) that
lives in the design or nowhere.

**So `every_ms` is a `Unit` field**, on the **source** stage — the one the chain starts from:

- optional, `skip_serializing_if = "Option::is_none"`, so every existing composition file reads and writes
  byte-identically (`composition_persist`'s round trips say so);
- mapped through the composition graph both ways (`P_EVERY_MS`), because a field a UI can set and the file
  then drops is a field nobody can trust;
- **refused** by `validate` on a stage that also states a `pulls` (that stage is called by whatever pushes
  into it — a clock of its own is a second source of control), on any unit that is not a stage, on
  `every_ms: 0` (a pump with no period runs flat out, and that is what stating **no** period says), and on
  two units at once (one chain, one pump);
- stated in the design prompt's rules, so a model writing a design can produce one, and in
  `docs/composition-format.md`, so a person can.

**`ramen_chain_source` is the one answer, and `every_ms` narrows it.** The stage a chain starts from is the
stage that *states a period* when one does, and the first source otherwise — one function, read by
`stage_unit_header` (which stage declares `pump()`), `unit_source` (which one gets a definition),
`ramen_main` (which stage the loop drives, and at what rate) and `requires_block` (`toolkit`, only when
there is something to pump). Written four times, those could disagree; written once, they cannot.

**Three files, one call.** For the stage the pump drives:

- `include/<id>.hpp` declares `bool pump();` — the entry point, **and the one method the chain never
  calls**, which is why it is a declaration there and a definition in the source, the split every other
  body of a unit follows. The class doc gains the bullet, the TODO now names `pump()` as the body the
  device calls go in (it used to say "nothing in this class is called by the chain yet"), and the period is
  named where the fill reads it: *"called once per pass, 120000 ms apart as the design states"*;
- `src/<id>.cpp` defines it, with the port to push on named: `out_readings(...)`;
- `main/main.cpp` gets the loop: a `PumpArgs { spire::Task*; <ns>::<Type>*; }`, a **free function** body
  (`void pump_body(void* raw)` — `start` takes a function pointer and a `void*`, never a lambda) looping
  `while (task->should_run()) { if (!stage->pump()) ESP_LOGW(...); vTaskDelay(...); }`, and the three
  numbers the design does not state as `constexpr`s that say **whose** they are: `kPumpStackBytes = 4096`
  (one task runs the whole chain, so the stack holds every stage downstream), `kPumpPriority = 4`,
  `kPumpCore = tskNO_AFFINITY`. `app_main` starts it, then **parks** on `vTaskDelay(portMAX_DELAY)` rather
  than returning: the stages are its locals and the pump holds their addresses, and FreeRTOS deletes
  `app_main`'s task when it returns.

**A design that states no period is not a gap.** The loop then keeps none — `vTaskDelay(1)`, one tick —
and the file says why: a loop with no delay at all starves every task below it, and a pump driven by what
it reads (the insect trap's `capture`, at camera rate) genuinely has no period to keep. That is the case
the worked example states, deliberately: `every_ms` is for a **paced** product, and stating a period for a
camera would be inventing a cadence the hardware already sets.

**The controls.** `a_period_the_design_states_is_the_loop_the_pump_keeps` pins the field end to end: it is
read back from the design, it reaches `main/` as `kPumpEveryMs` beside the sentence naming the design as its
source, the loop keeps it with `pdMS_TO_TICKS`, the header declares `pump()` and names the period, the
source defines it and names the port, the scaffold's own source is still the source (`redeclared_contract`),
and a period on a stage that pulls is refused with its reason.
`the_pump_the_chain_asks_for_is_one_the_build_can_include` now reads the loop rather than a paragraph, and
`a_ramen_chain_is_wired_the_way_the_design_states_it` asserts the pump's start call, the free function, the
scaffold's numbers saying whose they are, `vTaskDelay(1)` with no `kPumpEveryMs` in sight, and the parking
`app_main` — and still compiles the file, which is what makes the claim about the call sites real.

The request a stage's fill is **sent** carries the same facts, and that is the door it is now read through:
`a_stages_fill_request_keeps_the_facts_the_gate_checks` — the control 7f added for the bounded request 7h
made the product's — asserts `bool pump();` in the header it quotes, the class doc's bullet naming `main/`
as the caller, `out_readings` as the port a pass pushes on, and, for a design that states **no** period, the
sentence that says so rather than a blank somebody would fill with an invented number. Then the same chain
with `every_ms: 120000`, where both phrasings of the period are asserted. A `pump()` that reached the header
on disk but not the prompt would be a body no fill was ever told to write.

**And the review reads it.** The wizard's review is a second reader of the same design
(`ApplicationDesign.Unit` in `ui/swift`), so a field that reader does not decode is a fact the reviewer
cannot check: a chain paced to two minutes and a chain that runs at camera rate review identically
without it. It decodes there as `everyMs` (a number, from the format's own spelling) and joins the
stage's one line — `stage: pulls nothing, pushes readings, pumped every 120000 ms` — while a stage that
states no period keeps the line it had, because absence is still a fact rather than a gap. Pinned by
`stagePeriodReviews` in `SpireUITests`. The UI *reads* a design and never writes one back, so this was a
hole in the review rather than a field that could have been dropped on save.

**Still not done.** Nothing in this stage. What remains in the plan is measurement rather than scaffolding:
the bounded request has to be *run* against the device now that it is the one the product sends, and that is
a live-run question rather than a code one.

### Stage 7j, built (2026-04-12) — the gate's third leg becomes the product's verdict

**The gap this closes is the one the whole plan was pointed at.** `implemented=` had been a column the
**harness** could read and the **product** could not: a fill that compiled and passed while implementing
nothing was measured as a failure by `AnswerGate::ok()` and kept by the spine that would accept it.
Stage 5 said so in as many words ("it is not yet in the shipping gate") and left it there deliberately,
because enforcing it decides what a user's component edit is allowed to look like.

**What changed, in the spine.** `CodeObs` gained a third signal, `redeclared: Option<String>` — the
gate's own sentence when the source on disk is not the unit, `None` when it is. `CodeModifyBackend`
gained `redeclared_contract()`, defaulting to `None`, so the free-text `modify/code` driver (which has
no single unit to ask about) is unchanged. `CodeObs::is_clean()` now requires it to be `None`, and
`reject_round` treats `None → Some` as a regression — the same rule it already applies to a build or a
test that got worse — so a re-declaring answer is rolled back with the project restored byte-for-byte.

**`CoordinatorComponentModify` is the one backend that implements it**, and only for a **unit** (actor
or stage): a driver's source is written from a datasheet and a library component's from its protocol,
and neither is a class that could be re-declared beside its header's. It reads
`components/<id>/src/<id>.cpp` after the build and the tests, so it judges the bytes the test judged.
The first refusal writes `failed_shape_output`, cleared by `begin_attempt` exactly like the build and
test outputs — which is what lets the retry be re-asked **with the refusal's own words** instead of a
build error it does not have.

**The repair runs before the verdict, not instead of it.** The edit path wrote the model's raw reply:
the normalizer ran only in `project_creation`, and the fold only in the harness. Both are now
`repair_filled_file(file, content, ident, header)` in `idf_projects`, called from the component
backend's `plan()`, so the bytes the spine writes are the bytes the gate measures — the same function,
in the same order (`normalize_filled_cxx`, then `fold_inline_class`), that the harness already used.
A structure that can be repaired mechanically is repaired; only an answer that is *still* not the unit
after that is refused.

**The behavior change, stated as one.** A user's component edit can now be rolled back for something
the compiler did not object to. That is deliberate — the alternative is keeping dead code — but it is
new rollback semantics, so it has its own control: `rolls_back_an_answer_that_is_not_the_unit` scripts
a green build and a passing test with a re-declared contract and asserts the bytes are restored and the
refusal reaches both the report's caveats and `summary()`. On the repair side,
`a_planned_rewrite_is_repaired_into_the_unit_before_it_is_written` takes the Stage 5 inline-class answer,
runs it through `repair_filled_file`, and asserts the result passes `redeclared_contract` — with the
control that the same answer *without* a header is left re-declaring, which is the driver/library case.

**What was still not measured at this stage.** The shipped path itself: this is a code change with offline
controls. The arm now asks the product's door (Stage 7k), so the run that would say what the product's gate
accepts is a command away rather than a code change — and it has since been run: the big-window A/B and the
deep arm both go through `component_edit_request` and the real gate (7n), so what the product's gate accepts
is measured now, not claimed here.

### Stage 7k, built (2026-04-12) — the arm asks the product's door, and a stage is measured at all

**Arm B now asks the door the product asks.** `the_bounded_request_loses_nothing_on_the_real_model` built
its bounded arm with `unit_fill_request` directly — a function the product happens to call, not the call
itself. Stage 7h made `component_edit_request` return that projection for a unit, so the arm is now built
through `component_edit_request`, and the number describes the prompt the product ships. The control that
keeps the two from drifting is offline:
`the_bounded_request_is_smaller_and_keeps_every_fixed_fact` asserts the product's door returns the bounded
request byte for byte, beside the size claim it already made.

**A stage is now a measured unit.** Every live number before this was an actor (`air_quality`); a stage is
the other half of a composition and the one `main/`'s pump calls, and it had never been run — the arm that
runs it is below. The chain is
`examples::RAMEN_STAGE_CHAIN` — promoted out of a test-local const so the request control and the harness
build **one** chain — a source stage `read` wrapping the driver `sen66`, and one consumer `show`.

`stage_fixture()` scaffolds it with the library the stage's header needs. The control is the fixture
itself: `the_stage_gate_judges_the_scaffolds_own_source` asserts the scaffold's own source compiles, passes
its host test and is the unit (`redeclared_contract`), which is what makes a stage verdict about a fill
rather than about a broken tree. The **fold** is recorded, not required — a stage's class is a pair of port
lambdas declared in its header, so its source has no class to move: the control pins `folded=false` with no
refusal, and a stage answer that *does* re-declare is still refused by the third leg (asserted on the bytes,
without a build). Its counterpart `deep_stage_fixture()` — the same chain with `Readings.temperature` declared and a
filled `sen66` — is what closed the stage arm's `pushes-a-built-value`; see Stage 7n's close-out below.

The live arm is `the_stage_fill_lands_on_the_real_model`: arm `C/stage`, the product's request, the same
tally (`compiled`/`test-passed`/`implemented`, fold and repair columns, the capped retry) and the same
hand-off command as the actor arm. It has since been run — on `deepseek-chat`, three answers, the real gate:
**compiled · test-passed · implemented 3/3 · 3/3 · 3/3, all first pass**, `folded=nothing-to-do` (as expected —
a stage's class is a pair of port lambdas in its header, so there is nothing to move), all three answers
byte-identical, at 3,533 prompt tokens per call. The answer was a guarded `Read::pump()` that null-checks
`sen66_`, probes it, and emits `messages::Readings` on the port. On AFM the same request was 1/3 compiled;
the request and the gate did not change between the two, only the model and its window.

### Stage 7l, built (2026-04-12) — the deep fixture, and the value the bounded request cannot carry

**The shallow fixture's degeneracy, made explicit.** `rolling_average` was a `bool run()` stub and
`messages::Report` was empty, so a unit could only prove its *structure*: it could call `run()` and send
nothing, and both were "implemented". The deep fixture is the same application with the two things that
make a value real:

- a **library component that computes** — `rolling_average` is written as a fill would leave it:
  `push(float)`, `average() const`, `count() const`, a fixed window, and the same table-of-cases test. The
  shallow fixture stays beside it, because a rate from one is only comparable with the other if both exist;
- a **design that declares its message fields** — `examples::PM25_METER_DEEP`, where `Reading.pm_2_5` and
  `Report.average` are stated rather than left to the fill.

`the_deep_fixture_gate_judges_the_scaffolds_own_source` proves the deep tree is real: the unit's own
source compiles and passes with the computing library and the declared fields.

**The limit it found.** The declared fields reach `messages.hpp` (the scaffold writes them) and the **full**
request carries them inside the composition it renders (`- name: pm_2_5`). The **bounded** request — the
product's since Stage 7h — drops the composition and states the unit's slice, its header and the wrapped
APIs, but not the declarations. So a fill the product sends knows `messages::Report` by name and not
`average`: it can send the type, not the value. The full request's YAML was the only place the field was
stated, and the projection was built to drop exactly that bulk.

`the_deep_fixture_shows_what_the_bounded_request_keeps` pins the real methods in both requests and the
fields in the tree and the full request; before Stage 7n's fix it pinned their *absence* from the bounded
one, and a change that carried them failed it by name. Stage 7m measured what carrying them costs
(~59 tokens, 0.7% of the window) so the trade was made on a figure rather than on the adjective "small".
**The limit was closed in Stage 7n** (below): `declared_message_types`' lines are in `UnitFillContext`, and
the test now pins their presence.

### Stage 7m, built and run (2026-04-12) — the deep arm, the declared fields' price, and what the model did with them

**The deep fixture's arm is wired.** `the_deep_fill_lands_on_the_real_model` is arm `D/deep`: the deep
fixture, the product's request, the same gate and the same capped retry as the other three. What it adds is
the question the shallow fixture cannot ask — whether an answer **calls the library it was handed**. Its
report carries the gate's verdicts plus one counted line: `calls the library's push()/average() in X/N`,
and `names the declared field pm_2_5 in Y/N`. The second is counted and never asserted: the bounded request
does not state the field, so an answer that omits it has done nothing wrong, and the count is what turns
Stage 7l's limit from a claim about the prompt into a measurement of what a fill does without it. It was
**run** on 2026-04-12 (the numbers are below); the hand-off command is in its doc comment.

**The price of closing 7l's limit is 0.7% of the window.** 7l left the fix as "bring
`declared_message_types`' lines into `UnitFillContext`" and the cost as "small" — which is not a figure a
window trade can be made on. The block is now one function, `declared_message_types_block`, rendered by the
composition prompt and measurable offline, because it is a function of the design alone: one measurement
settles it for every fill of every unit in that design.
`the_declared_fields_the_bounded_request_carries_cost_this_many_tokens` pins the text byte for byte and
measures it: **~59 tokens for the deep fixture's two fields — 0.7% of the 8192-token window**, the one-time
heading being the larger part and each further field about eight. The test fails above 1.5%, so a design
that declares dozens of fields re-opens the decision instead of quietly spending what Stage 7h bought.

So both halves of 7l were in place before either was decided: the cost was a number, and the answer that
would use the fields was a measurement waiting on a device. Then the device answered.

**The run (2026-04-12, arm64 macOS 27.2.1, `spire-afm-bridge`).** Three answers per arm, the product's
request, the real gate. The prompt estimates: full **7201** tokens, bounded **2858** (60% smaller), the
deep fixture **2642**, the stage **3401**.

| Arm | answered | refused | compiled | implemented |
| --- | --- | --- | --- | --- |
| A/full | 1/3 | 2/3 — 8193 and 8195 tokens against 8192 | 0/1 | 0/1 |
| B/bounded | 3/3 | 0 | 2/3 | **2/3** |
| C/stage | 3/3 | 0 | 1/3 | 1/3 |
| D/deep | 3/3 | 0 | 0/3 | 0/3 |

**The bounded request does not cost accuracy — on this sample it buys it.** The full request was refused
outright twice for exceeding the window, and the one answer that got through failed to link: `0/1`. The
bounded request answered every time and filled **2/3**. So Stage 7h's shrink did not trade reachability
for correctness — it delivered both, and `A`'s `implemented=0/1` is the strongest statement the shrink has.

**The 7l hole is real, and it is a wrong answer, not a missing one.** All three deep answers call the
library they were handed — `rolling_average_.push(…)`, `rolling_average_.average()` — so the bounded
request *does* carry the library's API. But all three guess **`pm25` for the declared `pm_2_5`**, and none
gets it right (`names the declared field pm_2_5 in 0/3`). 7l stated the limit as "the field is absent"; the
measurement says what the absence does: the model invents a field name, and the answer does not compile.

**But the field block is necessary, not sufficient.** Two of the three deep answers also got the include
wrong (`<spire.hpp>`, `components/air_quality/include/air_quality.hpp`) — a second gap the declared block
does not address; only `d-deep-2`'s include (`<air_quality.hpp>`) was right, and its sole error was the
field. So closing 7l would unblock the field error in all three and plausibly compile `d-deep-2`, but the
deep fixture would still fail 2/3 on the include. The honest reading: **carry the fields, and then state
the include set the same way** — one fact further along the same discipline.

**The stage arm is the weakest (1/3).** Its failures are device-API guesses (`sen66_.value_->probe()`,
`Readings::read(…)`) — the model does not know `sen66::Sen66`'s surface or the `optional` wrapper it is
held in. The header carries the device; its call structure should too.

**The caveats, stated as they bound the claim.** One 3-answer sample per arm on one machine; the model is
non-deterministic (`repeatable=false` at temperature 0.2), so `B` at 2/3 could be 1/3 or 3/3 on another
draw; AFM reports no tokens, so the sizes are `estimate_tokens`; and `A`'s 0/1 is one answer, not a rate —
it was mostly *refused*, which is the point. None of these weakens the two facts that matter: the full
request cannot be sent, and the bounded one does not state the field the answer needs.

The two deferred decisions are settled on figures. Does shrinking cost accuracy? **No — here it gained it**
(`B` 2/3 against `A` 0/1). Is 0.7% of the window worth carrying the fields for? **Yes, but it is a first
step:** the block removes a field error that was 3/3, and the run showed the include set is the next fact
the bounded request owes the model.

### Stage 7n, applied (2026-05-12) — the fields carried, and the pivot off AFM

The run above settled the two decisions the plan had been holding open, and both are now applied.

**The declared fields are carried.** `UnitFillContext` gained a `declared_message_types` field, populated
from `declared_message_types_block(design)` and rendered right after the unit's slice. So the bounded
request — the product's since Stage 7h — now states the field names and types the design declares, the
~0.7% of the window Stage 7m priced, and the deep arm no longer has to guess `pm_2_5`.
`the_deep_fixture_shows_what_the_bounded_request_keeps` pins the block's presence, and
`the_declared_fields_the_bounded_request_carries_cost_this_many_tokens` keeps its price on a figure rather
than an adjective.

**AFM is retired as the target.** The 8192-token window and a text-only API with no tokenizer were the whole
problem — not the fact that the model was local. Generation is meant to move to a local model on the Mac Mini,
where the window is no longer the constraint, through the provider abstraction that already exists: re-point
the `coding` role (and leave `base`), which is a config edit rather than a code change. That is **deferred
until the Mac Mini is reachable**, and nothing in the change above depends on it — the declared fields are
ordinary prompt content and are carried whichever model answers. The AFM bridge stays as an isolated optional
provider instead of being deleted, so the measurement machinery is not lost.

**What the run proved, and what it did not.** It proved the field discipline (state the fact and a fill uses
it; leave it out and the fill invents it, 3/3), the price of the block (0.7%), and that the verifier — compile
and host test, fold, repair, capped retry — is the part worth keeping regardless of which model generates.
It did **not** prove that shrinking gained accuracy: `B`'s 2/3 over `A`'s 0/1 is a window artifact (`A` was
refused, not answered).

The big-window A/B has since been run, on `deepseek-chat` (3 answers per arm, shallow `air_quality` fixture,
real gate), and it **falsified the "shrinking should hurt" prediction**: bounded was 38% of full's prompt
tokens and still better on structure — first-pass syntax 3/3 vs 0/3, and 3/3 vs 0/3 correct after one retry.
A's failures were task structure (one answer came back as DeepSeek tool-call syntax, the others as malformed C++),
not window pressure. The shallow fixture declares no message fields, so this run did **not** exercise the
`{declared_message_types}` carry.

**The deep arm has since closed that.** On `deepseek-chat` with the block carried, the deep fixture
(`Reading.pm_2_5`, `Report.average`, a computing `rolling_average`) answered compiled · test-passed ·
implemented **3/3 · 3/3 · 3/3 first pass**, used the library's `push()/average()` **3/3**, and named the declared
field `pm_2_5` **3/3** — the count that was **0/3** when the block was missing — byte-identically across all
three runs. Stage 7l's hole is closed against a real model. Numbers and reading:
`docs/small-model-fill-lessons.md`.

**And the confound in that 0/3 → 3/3 has since been retired.** Those two runs differed in both model and block.
Re-running the same AFM model on the same deep fixture *with* the block, three answers: compiled · test-passed ·
implemented **2/3 · 2/3 · 2/3 first pass** (3/3 after the capped retry), `pm_2_5` named **2/3** where it had been
0/3 — with the block as the only change. The one failure was structure, not naming: the answer re-declared the class
in the source, the build said `redefinition of 'AirQuality'`, and the retry returned the bodies-only file. So on
the 8K target the field problem is closed, and what remains is a structure problem the request names and the retry
repairs. n=3 at temperature 0.2, so the direction is the claim, not the rate.

**The A/B has since been run where the facts are equal on both sides.** The shallow run could not reach the
carry — its design declares no fields — so the comparison was repeated on the **deep fixture**, where both arms
carry `pm_2_5` and only size and structure differ. On `deepseek-chat`: full **22,302** prompt tokens → first-pass
syntax **0/3**, every failure the same structure (`<｜｜DSML｜｜ invoke name="bash">` reaching for `find` instead of
writing the file); bounded **8,208** (**37%**) → **3/3** first pass, **3/3** implemented, and 3/3 for full only
after the capped retry. On `apple_foundation_models`, the same pair against the 8,192-token window: full
**refused 2/3** with `Content contains 8193 tokens, which exceeds the maximum allowed context size of 8192` — one
token over — while bounded answered, compiled **3/3** first pass, and implemented 1/3 → **3/3** after the retry
(the two failures the familiar `redefinition of 'AirQuality'` structure). The same pair says the same thing from both
ends: on the device the full request cannot be sent at all, and on a model with room to spare it is answered
worse. Either way the bounded request is the one to send, and it is not for the reason Stage 7h gave.

**And the stage arm's `implemented=3/3` measured less than it looked.** The ramen stage answered 3/3, compiled and
passed — with a body that built nothing: `messages::Readings readings{};` and then `out_readings(readings)`, the
message pushed as the zeroes it was declared with. The gate could not say so, because a stage's scaffolded host
test claims the **structure** — every port the design named, the `>>` links, `pump`'s signature — and leaves the value
cases as a `TODO` for the fill. The harness now reports a column of its own, `pushes-a-built-value`
(`pushes_a_built_value`), and the measured answer scores **0/3**: `compiled=3/3 test-passed=3/3 implemented=3/3`
and nothing read. That is not a fact about the model — it is what a verifier built out of structure claims can and
cannot prove, which is why the stage's value cases are the next thing the fill should be asked for.

**And that `0/3` was half the fixture.** `RAMEN_STAGE_CHAIN` declares no `messages` and its `sen66` is a
`probe()`-only stub, so a fill had no field to assign and no accessor to assign from — `messages::Readings
readings{}` was the only answer the tree allowed. The measurement was repeated on `RAMEN_STAGE_CHAIN_DEEP`, which
declares `Readings.temperature`, ships a filled `sen66` with `float temperature() const`, and adds one stage rule
("a value it pushes is one it builds … one assignment per line"). On the same `deepseek-chat`, three answers:
`compiled=3/3 test-passed=3/3 implemented=3/3`, **`pushes-a-built-value: 3/3`**, prompt estimate 3,303 tokens
(shallow 3,401), 10,296 provider prompt tokens over the three calls. Each body is
`readings.temperature = sen66_->temperature();` before the push; `repeatable=false` only because one answer has an
extra blank line. The same request machinery, the shallow `0/3` and the deep `3/3` with the two facts as the only
change: the fill builds a value when it is given something to build from. `SPIRE_FILL_FIXTURE=deep` selects it
(the knob the actor arms already read); `the_deep_stage_fixture_shows_what_the_bounded_request_keeps` and
`the_deep_stage_gate_judges_the_scaffolds_own_source` keep it honest offline. The gate is still a structure claim — a
body that pushes the zeroes still reports `implemented` — so making the stage's host test assert a value case per
declared field remains the open change. Numbers and reading: `docs/small-model-fill-lessons.md`.
