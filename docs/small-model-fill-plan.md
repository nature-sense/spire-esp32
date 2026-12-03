# Small models for the unit fill — plan

**Status:** Part A (the assembler), the Stage 1 harness and Stage 2 (the keyless
on-device backend) are implemented. Stages 3 and 4 have been measured on one unit: the
full request sits 1–2 tokens **past** the on-device model's 8192-token window and is
refused about a third of the time, while the bounded one is answered and parses every
time — but the compile-and-test gold standard, now wired in, says the bounded fills
**do not build**: 0 of 6 compiled, against 1 of 2 for the full request.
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

Still open: the prompt facts above (include paths, qualified names), an
**out-of-line-definition check** so `passed` means "the answer is the unit" rather than "the
answer did not break the tree", sampling controls (`GenerationOptions(temperature:)` and a
`max_tokens` that stops a runaway generation), a wider sample, and the same measurement on a
smaller unit.

