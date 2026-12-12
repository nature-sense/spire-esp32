# Small-model unit fill — results and lessons

This is the retrospective for the "can a small on-device model write a unit's bodies" experiment
(`docs/small-model-fill-plan.md` is the plan it concluded). It records what was **measured**, what generalises
beyond Apple Foundation Models (AFM), and what the codebase keeps, flips and retires as generation moves to a
local model on the Mac Mini.

The short version: **local was never the problem.** An 8,192-token window and a text-only API with no
tokenizer were. The experiment's real output is a set of model-agnostic disciplines and a verifier worth more
than any generator.

## What was tried and why

A unit of an ESP-IDF application — an actor or a ramen stage — is written from its reviewed design: its
message, the peers it names, the header the scaffold wrote, and the device handles `main/` passes. The
proposal was to have a **small on-device model** fill the `TODO`s in that unit's source under a hard gate
(compile + host test, fold, repair, capped retry), so the change is accepted only if it is genuinely the unit.

Two request structures were built and compared from one tree:

- **Full request** (`unit_edit_request`) — the whole composition as YAML, the framework's rules in full prose,
  every invariant. ~7,201 estimated tokens.
- **Bounded request** (`unit_fill_request`, projected by `UnitFillContext`) — the unit's own slice of the
  design, its contract header, the APIs of the components it wraps, the device handles it is passed, and the
  rules its kind has to keep. ~2,858 estimated tokens, ~60% smaller. This is what the product sends since
  Stage 7h.

The device is an 8,192-token window. The live harness (`tests/small_model_fill_live_measurement.rs`) runs
each arm N times, against the real gate, and reports per-arm `compiled` / `test-passed` / `implemented`.

## What was measured

Run: 2026-04-12, arm64 macOS 27.2.1, `spire-afm-bridge`. Three answers per arm, the product's request, the
real gate. Prompt sizes are `estimate_tokens` (AFM reports no tokens).

| Arm | Request | answered | refused | compiled | implemented |
| --- | --- | --- | --- | --- | --- |
| A/full | full | 1/3 | 2/3 — **8,193** and **8,195** tokens against an **8,192** window | 0/1 | **0/1** |
| B/bounded | bounded | 3/3 | 0 | 2/3 | **2/3** |
| C/stage | bounded (stage) | 3/3 | 0 | 1/3 | 1/3 |
| D/deep | bounded (deep fixture) | 3/3 | 0 | 0/3 | 0/3 |

The deep arm (D) is the deep fixture: a library that really computes (`push(float)`, `average() const`) and a
design that really declares its fields (`Reading.pm_2_5`, `Report.average`). Beside the gate verdicts it
reports two counted lines the shallow arms cannot:

- `calls the library's push()/average()` — **3/3**. The bounded request does carry the wrapped API.
- `names the declared field pm_2_5` — **0/3**. All three wrote `pm25`, which does not compile.

And the price of carrying the declared fields was measured offline, as the block itself:
**~59 tokens for the deep fixture's two fields — 0.7% of the 8,192-token window** (the one-time heading is
the larger part; each further field is about eight tokens).

### The correction the deep arm forced

The headline "the bounded request gained accuracy — B 2/3 over A 0/1" is a **window artifact**, not a
prompt-engineering win. A did not *answer and fail*; it was mostly **refused** for exceeding the window
(8,193 and 8,195 against 8,192), and the one answer that got through failed to link. So the comparison of A
and B is not a comparison of two prompts on an answering model — it is one prompt that could not be sent,
against one that could.

The deep arm makes the same point from the other side. Dropping the declared fields did not make the bounded
request *smaller and equally good*; it made the fill **invent a wrong field name** 3/3 times. The shrunken
prompt was not more accurate. It was wrong, in a way the shallow fixture could not see.

### The caveats, stated as they bound the claim

One 3-answer sample per arm on one machine; the model is non-deterministic (`repeatable=false` at
temperature 0.2), so B at 2/3 could be 1/3 or 3/3 on another draw; AFM reports no tokens, so sizes are
`estimate_tokens`; A's 0/1 is one answer, not a rate — it was mostly refused, which is the point. None of
these weakens the facts below.

### The big-window A/B (deepseek-chat, 2026-05-12)

The same harness, one invocation, against a model that does not refuse: `deepseek-chat`, three answers per arm,
the shallow `air_quality` fixture, the real gate. This is the comparison the 8K window could not make — full and
bounded on a model where both *fit*.

| Arm | provider prompt tokens (3 calls) | first-pass syntax | collapsed | compiled after 1 retry | implemented after 1 retry |
| --- | --- | --- | --- | --- | --- |
| A/full | 22,647 | 0/3 | 1/3 | 0/3 | 0/3 |
| B/bounded | 8,631 (**38%** of A) | **3/3** | 0/3 | **3/3** | **3/3** |

The predicted direction is **falsified**. This is not "A ≥ B once the window stops refusing A": given room to
spare, the full request did **worse**, and its failure names the reason. One full-arm answer came back as
DeepSeek's tool-call dialect (`<｜｜DSML｜｜ calls>`, a `bash` invocation to `find` the repo), the others as
malformed C++ (`unknown type name 'I'`; `invalid suffix on literal` from a `pm2.5` literal). The full request —
the whole composition plus every rule in prose — reads as **a task to investigate**; the bounded one reads as
**a file to write**. That is lesson 7 with a measurement under it, and the opposite of "omission is all a
smaller prompt changes".

The bound is the fixture, not the model. The shallow example declares no message fields, so this A/B exercises
size, structure and task structure — **not** the `{declared_message_types}` carry. Arm B still invented member names
on its first pass (`report.pm25`, then `message.value`) and was closed only by the retry, whose prompt is the
compiler's own sentence: 3/3 of those retries then compiled, passed the host test and implemented the body. So
the two facts hold together on a big-window model — a file-structured request is answered as one first time (3/3 vs
0/3), and a fact the design did not state is still guessed until the verifier says its name. The deep fixture is
where that last point is tested with the carry in place — the run below.

### The deep fixture on the same model (deepseek-chat, 2026-05-12)

This is the arm that exercises the `{declared_message_types}` carry: a library that really computes
(`push(float)` / `average() const`) and a design that states `Reading.pm_2_5` and `Report.average`. Three
answers, the product's bounded request (estimate 2,700 tokens; the provider counted **2,737 per call**), the real
gate.

- **compiled · test-passed · implemented: 3/3 · 3/3 · 3/3 on the first attempt** — no retry needed.
- `calls the library's push()/average()` — **3/3**. `names the declared field pm_2_5` — **3/3** — the count that
  was **0/3** when the block was missing. `repeatable=true`: all three answers byte-identical.

The answer is the whole argument in six lines — the declared field, fed to the carried API, sent back as the
declared report type:

```cpp
void AirQuality::on_message(const messages::Reading& message) {
    rolling_average_.push(message.pm_2_5);
    view_.send(messages::Report{rolling_average_.average()});
}
```

Measured directly: with the block carried, on this model, the declared field is written **3/3** first pass. The
0/3 it replaces was the same fixture *without* the block, on AFM — so this run differs in both model and block
and on its own says only that the block is **used** when present (3/3), where its absence had a fill invent
`pm25` (0/3). **That confound has since been retired** by the run below: the AFM model re-run on this same
fixture with the block went 0/3 → 2/3 first pass, 3/3 after one retry, with the block as the only change. It
also sharpens lesson 4: `estimate_tokens` was within ~1.4% here (2,700 vs 2,737) and ~5% on the shallow
bounded arm — the 14% undercount was the **device tokenizer** at 8K, not the estimator in general.

### The block on the model it was written for (apple_foundation_models, 2026-05-12)

The deepseek run left one confound standing: its 0/3 → 3/3 changed both the model and the block. This run
removes it — the same on-device model and deep fixture as the table above, three answers, the only difference
being that the request now carries `{declared_message_types}`:

- **compiled · test-passed · implemented: 2/3 · 2/3 · 2/3 on the first attempt**, and **3/3** after the capped
  second turn (the one failure was repaired, 1/1 accepted).
- `names the declared field pm_2_5` — **2/3**, against **0/3** on the same model and fixture before the block.
  `calls the library's push()/average()` — **2/3**, naming the field the design wrote.
- The one failure was **not** a field name: answer #1 re-declared the whole class in the source, so the build
  refused it with `redefinition of 'AirQuality'`, the fold refused it in words ("every member is a declaration,
  and the declarations are `include/air_quality.hpp`'s"), and the retry returned the bodies-only answer. What
  is left on AFM is a *structure* problem the request already names and the retry already repairs — the field
  problem is gone.

At 8K the whole bounded request estimates 2,700 tokens including the block's 59, so the fact fits with room to
spare. Caveat, stated as it bounds the claim: n=3 and `repeatable=false` at temperature 0.2, so 2/3 could be
1/3 or 3/3 on another draw. The direction — 0/3 → 2/3 with the block as the only change, on the same model —
is the claim; the exact rate is not.

### The stage arm on the same model (deepseek-chat, 2026-05-12)

The third unit kind — a ramen **stage**, whose class is a pair of port lambdas in its header rather than an
actor — was the last live arm, and on AFM it managed **1/3 compiled**. On `deepseek-chat`, three answers at
3,533 prompt tokens per call (estimate 3,401, within ~4%):

- **compiled · test-passed · implemented: 3/3 · 3/3 · 3/3 on the first attempt**, `repeatable=true` (all three
  byte-identical), `folded=nothing-to-do` — recorded rather than required, since a stage has nothing to move.
- The answer was a guarded `Read::pump()`: null-check `sen66_`, `probe()` it, build `messages::Readings` and
  hand it to the `out_readings` port. (The gate is the stage's own host test against the scaffold's fake bus,
  so "implemented" here is the contract's, not a measured temperature — the count measures landing.)

For this arm the request and the gate are the same on both runs — what changed is the model and its window, and
1/3 became 3/3. That is a clean control: the stage failure was not the prompt's facts.

**But `implemented=3/3` measured less than it looked, and the run read as a fill when it was a seam.** The answer
was `bool Read::pump()` guarding the handle, calling `sen66_->probe()`, and then:

```cpp
    messages::Readings readings{};
    out_readings(readings);
```

It declares the message with `{}` — every field zeroed — and pushes it unchanged. Nothing was read; the sensor is
only probed. All three answers were identical (`repeatable=true`), so this is not a draw that went wrong: it is
what the model writes when the prompt names the ports and the gate asks for structure. And the gate passed it, because
a stage's scaffolded host test claims exactly that — the ports the design named, a value on each edge, the `>>`
links compiling in the direction the value travels, `pump`'s signature — and leaves the value cases as a `TODO`
("the cases that matter — what this stage makes of a value it pulls, and what it pushes on"), since only the fill
knows what the stage makes of a value. A gold standard that says `implemented` for that is measuring the seam.

So the arm now asks the question the gate cannot: `pushes-a-built-value: 0/3`. `pushes_a_built_value` reads the
answer for a message declared with `{}` and asks whether any field of it is ever **assigned** before it is pushed —
`readings.pm_2_5 = …` counts, `readings.pm_2_5 == 0.0f` does not, an aggregate built with values or a message taken
from the driver whole counts. The column is reported, not asserted, for the same reason every other rate is: 0/3 is
the finding. Its control (`an_empty_message_pushed_onward_is_not_a_fill`) feeds it the measured answer — which must
say **no** — beside structures that do build a value and one that only compares, so the column cannot quietly become a
check that cannot fail.

### The stage arm on a fixture with a value to carry (deepseek-chat, 2026-06-12)

The `0/3` above was measured on a fixture that could not have produced anything else. `RAMEN_STAGE_CHAIN`
declares **no `messages`**, so `messages::Readings` has no fields; and `sen66` is `add_component(…, Driver, "i2c")`
— a stub whose only method is `probe()`. A fill had no field to assign and no accessor to assign from, so
`messages::Readings readings{}` was the only answer the tree allowed. Half the `0/3` was the fixture, not the model.

So the measurement was repeated on `RAMEN_STAGE_CHAIN_DEEP` — the same chain with `Readings.temperature`
declared, a filled `sen66` whose `float temperature() const` returns the value, and the stage's own `provides`
sentence about what it does. The request states a rule too ("a value it pushes is one it builds … one assignment
per line"), because a field name alone does not say to assign it. `SPIRE_FILL_FIXTURE=deep` selects it, the same
knob the actor arms read:

| Arm | fixture | estimate | provider prompt tokens (3 calls) | first-pass syntax | compiled · passed · implemented | `pushes-a-built-value` |
| --- | --- | --- | --- | --- | --- | --- |
| C/stage | shallow | 3,401 | 10,599 (measured earlier) | 3/3 | 3/3 · 3/3 · 3/3 | **0/3** |
| C/stage | deep | 3,303 | 10,296 | 3/3 | 3/3 · 3/3 · 3/3 | **3/3** |

All three deep answers carried the same body:

```cpp
bool Read::pump() {
    if (!sen66_->probe()) {
        return false;
    }

    messages::Readings readings{};
    readings.temperature = sen66_->temperature();
    out_readings(readings);
    return true;
}
```

`repeatable=false` — answer 1 differs from 2 and 3 by one blank line, so the body is the same and only the
whitespace moved (the temperature is not 0). The claim is the **direction**: the same model, the same request
machinery, the shallow `0/3` → deep `3/3` with the two facts as the only change. The prompt did not grow (estimate
3,303 deep against 3,401 shallow, within noise): the tree gained a field and an accessor, and the request lost the
shallow stub's prose, so the fact was nearly free.

The reading: a stage's `implemented` is a structure claim whichever fixture it is measured on; `pushes-a-built-value`
is the meaning, and it moves when the fill is **given something to build from**. A prompt rule alone would have
been a sentence with no field to apply it to. `the_deep_stage_fixture_shows_what_the_bounded_request_keeps` pins
both facts in the bounded request, and `the_deep_stage_gate_judges_the_scaffolds_own_source` keeps the fixture
itself buildable — so the `3/3` is about a fill, not a tree that only compiles by accident.

### The A/B where the facts are equal on both sides (deepseek-chat, 2026-06-12)

The shallow A/B above could not reach the `{declared_message_types}` carry: its design declares no message fields, so
the composition arm A renders and the block arm B carries both end up stating none — neither arm has a fact to be
right or wrong about. Running the same pair on the **deep fixture** holds the facts equal on both sides and leaves
size and structure as the only variables — the control for "does shrinking help" that the shallow run could not be.
`SPIRE_FILL_FIXTURE=deep` selects it; the premise needs no new test, because
`the_deep_fixture_shows_what_the_bounded_request_keeps` already asserts that both requests carry `pm_2_5`.

| Arm | estimate | provider prompt tokens (3 calls) | first-pass syntax | compiled first pass | after 1 retry |
| --- | --- | --- | --- | --- | --- |
| A/full | 7,069 | 22,302 | 0/3 | 0/3 | 3/3 |
| B/bounded | 2,700 | 8,208 (**37%** of A) | **3/3** | **3/3** | — (not needed) |

The direction is the same as on the shallow fixture, and now it cannot be attributed to the fields: the two arms
carry the same facts. What arm A does **with** the larger request is the finding — all three answers began "I'll
write the `air_quality` actor. Let me first look at the existing files to understand the exact structure." and then sent
DeepSeek's tool-call dialect (`<｜｜DSML｜｜ invoke name="bash">` around a `find` of the tree). That is not malformed C++,
it is the wrong *kind of turn*: handed the whole composition and every rule in prose, the model answers as an agent
that investigates; handed the unit's slice, it writes the file. The gate then refused the markup
(`unknown type name 'I'`, `unexpected character <U+FF5C>`) and the retry — "the build refused the answer you just
wrote", carrying the compiler's sentence — returned the bodies 3/3.

Two things worth keeping from this run. First: `describe_collapse` is a **loop** detector and said `collapsed=0/3`
for A, correctly — a reply that narrates and calls a tool is not a repetition loop, so the tally that reads
`syntax_ok=0/3 collapsed=0` is the honest one. Every answer is kept (`a-full-N.cpp`), so the structure is documented
rather than inferred. Second: B was **not** byte-identical here — two of three answers wrote `#include
<air_quality.hpp>`, one `#include "air_quality.hpp"`, both compiling (`repeatable=false`). Reproducibility of a
*correct* answer is not the same as reproducibility of a reply; the shallow arm's byte-identical run was the
exception, not the rule.

### The same A/B against the 8K window (apple_foundation_models, 2026-06-12)

The same pair, the same fixture, the provider the window belongs to — and here the answer is not a rate but a
refusal:

- **A/full refused 2/3**: `Content contains 8193 tokens, which exceeds the maximum allowed context size of 8192` —
  **one token** over, at a 7,069-token estimate. The single answer that got through failed the gate
  (`'override' specifier is not allowed outside a class definition`) and was repaired by the retry.
- **B/bounded: 3/3 answered, 3/3 first-pass syntax, compiled 3/3**, implemented **1/3** first pass and **3/3** after
  the capped retry. Both failures were the fold's refusal — the answer re-declared the class ("the class it declares
  has no member body to move: every member is a declaration, and the declarations are `include/air_quality.hpp`'s —
  this file is where their bodies go") and the build said `redefinition of 'AirQuality'`: the structure problem the
  request names and the retry repairs, unchanged from the earlier AFM run.

So the two providers say the same thing from opposite ends. On the device the full request **cannot be sent**; on a
model with room to spare it is sent and answered **worse** (0/3 first pass against 3/3). Neither result is window
pressure alone and neither is omission alone: it is the structure a request has when it is the whole design, set against
the structure it has when it is one file's worth of facts.

The AFM run also turned up a reporting bug worth fixing rather than reading around: the refusal line was cut to 160
characters mid-word, so it printed `pire/spire-esp32/tools/afm-bridge/spire-afm-bridge` exited exit status: 1:` — a
fragment the eye takes for the path, with nothing saying a word was lost. `tail()` now cuts on a word boundary and
leads with `…`.

## The lessons (model-agnostic)

1. **Deterministic facts belong in typed code fields, never in the model's recall.** Proven both ways on one
   model: on AFM, denied the declared field the deep arm invented a plausible wrong one 3/3; given it, the same
   model wrote `pm_2_5` 2/3 first pass (3/3 after one retry). A field name, a type, an include path — if the
   design or the header knows it, the prompt must state it.
2. **The verifier is worth more than the generator.** The gate — compile + host test, fold, repair, capped
   retry — is 100% model-agnostic and is what makes a generated fill trustworthy. It is the part to keep and
   never weaken; swapping the model behind it changes nothing about the guarantee.
3. **"Drop a fact, get that specific error" is a method.** Withhold one deterministic fact at a time and
   instrument its failure mode. The deep arm was built to enumerate the facts the bounded request omits and
   measure what each omission does — a field name wrong 3/3, the include set wrong 2/3 — rather than assert
   that a smaller prompt is fine.
4. **Budget with the deployment tokenizer, never `chars/4`.** The full request estimated ~7,201 tokens by
   `estimate_tokens` and was **8,193–8,195** by the device's own tokenizer — a 14% undercount that caused the
   refusals. A budget is only a budget against the tokenizer that will actually run.
5. **Optimise cost per *correct fill*, not cost per call or per token.** Retries, refusals and wrong-but-
   compiling code dominate the real cost. A smaller prompt that omits a fact and yields a wrong answer is more
   expensive than a larger prompt that compiles first time.
6. **The provider abstraction makes the backend a swap, not a rewrite.** The role pointers (`coding` vs
   `base`) already point generation at a config URL; moving where generation runs is an edit to `LLMConfig`,
   not to the fill pipeline.
7. **Match the interaction pattern to the task structure.** A fill is a one-shot completion judged by a
   deterministic gate — it is a projection of known facts, not a search. Chat, capture and add are
   tool-calling. Using one pattern everywhere is what makes the wrong part expensive.
8. **A verifier is only as strong as the assertions it carries.** The stage arm's answers compiled, passed the
   stage's own host test and were reported `implemented=3/3` while building nothing — `messages::Readings
   readings{}` pushed onward as the zeroes it was declared with. The gate was not lying: its value cases are a
   `TODO` the fill is meant to write, so what it could claim was the **structure**, and the structure held. A gate's
   `implemented` means "everything this gate asserts", which is a smaller claim than the word suggests; say which
   assertions back a number before trusting it.

A meta-lesson sits across all eight: **count, don't assert, when you don't yet know the answer.** The deep arm
was built to be fooled and to say so, which is how the window artifact was caught — and the stage arm, written to
count what the gate could not, is how the seam was caught.

## What the codebase keeps, flips and retires

### Keep (no change; blessed as durable)

- **The gate / fold / repair / capped retry** — `normalize_filled_cxx` and `repair_filled_file`
  (`crates/spire-esp32/src/build/idf_projects.rs`) plus the compile-and-`ctest` gate in the coordinator. The
  crown jewel; keep, and never weaken.
- **The provider abstraction and role pointers** — `spire-core/src/subsystems/llm/llm.rs`. This is what makes
  the Mac Mini swap a config edit.
- **The local embedder** — `spire-core/src/embedder/candle_embedder.rs` (`all-MiniLM-L6-v2`, 384-dim,
  candle/Metal). AFM cannot serve as an embedder (its `ChatSession` returns text only — no embeddings, no
  hidden states); the repo already has the right tool.
- **The typed-field projection** — `UnitFillContext`, `unit_design_block`, `declared_message_types_block`.
- **The live measurement harness** — `tests/small_model_fill_live_measurement.rs`. Repurposed as the A/B
  instrument for the next model, and the owner of every column the gate cannot produce: the library and
  declared-field counts on the deep arm, and `pushes-a-built-value` on the stage arm.

### Flip (applied)

- **Re-include the declared fields.** `UnitFillContext` now carries `declared_message_types`, rendered right
  after the unit's slice: the ~0.7% of the window the measurement priced, and the fact whose absence wrote
  `pm25`. The block was load-bearing; the projection had dropped it.
- **Point `coding` at the local server; leave `base` — a config edit, not part of this change.** With the
  window no longer the constraint, generation is meant to reach a local OpenAI-compatible endpoint
  (`LLMConfig` documents the structure, e.g. `http://10.0.10.131:8000/v1/chat/completions`). This is deferred
  until that box is reachable, and **nothing above depends on it**: the declared-fields fix is ordinary
  prompt content and ships whichever model answers. Until then generation stays on whatever the configured
  profile already points at.
- **Adopt cost per correct fill as the selection metric** in place of raw token size.
- **State the include set next.** The run showed 2/3 of the deep answers got the `#include` wrong; the
  declared fields were the first dropped fact, not the last. State the include set the same way.

### Next (measured, not applied)

- ~~**Ask a stage's fill for its value cases.**~~ **Addressed by giving the fill facts, and measured.** A stage's
  scaffolded host test still leaves the value cases as a `TODO`, so `implemented` is a structure claim on any fixture.
  But the column that measures the meaning, `pushes-a-built-value`, went **0/3 → 3/3** when the deep stage fixture
  declared `Readings.temperature` and gave `sen66` a `float temperature() const`, and the stage rules added "a
  value it pushes is one it builds … one assignment per line". The `0/3` was half the shallow fixture's omission —
  the same class of gap the deep actor fixture was built to expose — not the model refusing to build a value.
  **What is still open:** the gate does not assert a value, so a body that pushes the zeroes still reports
  `implemented`. Making the scaffolded host test assert one value case per declared field (so `implemented`
  itself means "read something") is a separate change, not yet made; until then `pushes-a-built-value` is the
  column to read.
- **A "not a file" check beside the loop detector.** `describe_collapse` catches *repetition* — one line that is
  half the reply, one line repeated — and it correctly does not catch an answer that narrates and calls a tool
  instead of writing a file, which is what the full request produced 3/3. Today the fold stages that markup and the
  compiler refuses it, so the repair loop closes it; a named check would say *why* in one sentence, in the place
  that already has the vocabulary.

### Retire (doc note, no code change)

- **Stop investing in the AFM bridge.** `tools/afm-bridge/` stays as an isolated optional provider — a clean
  seam, so it can be kept without being maintained as a path forward.
- **The bounded request survives as the harness's arm B**, even where the product stops needing to shrink.

## The pivot: local models on the Mac Mini

The instinct to run locally was right; the specific constraint that made the experiment hard was not local
inference but an 8K window and an API with no tokenizer. On the Mac Mini the window is not the constraint, so
the shrink that Stage 7h introduced loses its reason to exist as a *default* — it becomes a feature flag whose
reason-to-exist is gone.

The prediction to **falsify, not assume** was: against a big-window model (`deepseek-chat` is 64K/128K
context), the shrink should *hurt* — A/full should be at least B/bounded, because omission costs accuracy and
the window pressure is gone. It has been run, and it is **falsified** (see *The big-window A/B* above): the
bounded request was 62% smaller and still better on structure — first-pass 3/3 against 0/3, and 3/3 vs 0/3
correct after one retry. The shrink is not only an 8K workaround; a request structured like the file it asks for is
answered as one. And the declared-fields carry, which the shallow A/B could not reach, was run on its own deep
fixture: with the block present the fill named `pm_2_5` and used the library **3/3**, first pass and
byte-identically — the hole Stage 7l found is closed against a real model.

The A/B itself was then repeated **on that deep fixture**, so that the fields are equal on both arms and only size
and layout differ: full 22,302 prompt tokens against bounded 8,208 (**37%**), and first-pass structure 0/3 against
**3/3** on `deepseek-chat`. On the 8K provider the same pair stops being a comparison at all — the full request is
**refused at 8,193 tokens against an 8,192 window** (one token over) while the bounded one answers, compiles 3/3
first pass and fills after the retry. Both ends of the window range agree, and neither agreement is about size: a
request that is the whole design is answered as an investigation, and one that is a file's worth of facts is
answered as a file.

See also: `docs/small-model-fill-plan.md` (the plan and its Stage 7n close-out), and the harness's arm
definitions for how each measurement is assembled.
