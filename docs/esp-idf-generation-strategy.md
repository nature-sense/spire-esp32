# The sweet spot: a way forward for reliable ESP-IDF code generation

<!--
  Where the generator is headed, not what to build next. sen66-reader ships first, unchanged.

  The whole document is one sentence applied to specific cases: each layer owns what it is uniquely
  good at, and no layer is asked to do what another does better. Deterministic code owns what must be
  exact; the model owns what only has to be reasonable; a deterministic gate checks what the model
  produces.

  Written after the storage/hub fill failures, where a model wrote `static_assert(sizeof(SampleRecord)
  == 48)` against a struct that is 56 bytes once alignment is counted. That failure is the clearest
  evidence for the thesis below: the model was asked to be *exact* and guessed.
-->

## The problem in one paragraph

The tool turns a reviewed design — a composition, plus board facts — into a working ESP-IDF project.
Part of that is deterministic (the scaffold) and part is generated (the fill, where a model writes the
component behaviour). The tension in the middle of everything is this: **code that must compile is
exact, and a model's output is probabilistic.** Every serious failure so far — the `sizeof == 48` vs
`56` record bug being the cleanest — is the model being asked to be exact and then guessing.

## The sweet spot, stated once

> Each layer owns what it is uniquely good at, and no layer is asked to do what another does better.

- **Deterministic code** owns everything that must be *exact*.
- **The model** owns everything that only has to be *reasonable*.
- **A deterministic gate** checks everything the model produces.

That is the whole strategy. Everything below is this sentence applied to a specific case.

## The division of labour

| Owner | Owns | Example |
|---|---|---|
| **Scaffold** | what is derivable from the composition + library | message types, wiring, build files, the test harness, record layouts |
| **Library** | reusable behaviour | drivers, serialization helpers, protocol code — written once, tested once |
| **Fill** | product-specific behaviour only | "refuse a session when the card is absent", "forward a tick with `time_valid` set" |

The line is one question: **does the model have to be *right* about something exact, or *reasonable*
about something behavioural?** Exact goes to scaffold/library; behavioural goes to the fill. This is
what stops the scaffold from ballooning into a bespoke compiler — it owns only what is derivable, not
all behaviour — and keeps the fill small enough to train for.

## Three failure modes, three owners

The failures we have seen are not one kind of problem, so no single tool fixes all of them:

| Failure mode | Real example | Who fixes it |
|---|---|---|
| **Knowledge gap** — the model doesn't know a fact or API and invents one | `#include <spire/actor.hpp>` | **RAG** (board YAML + device facts) |
| **Convention drift** — the model doesn't know the house style | reading `p.seen` off a ref, wrong harness structure | **fine-tuned model (LoRA)** |
| **Exactness error** — the model is asked to be byte-right and guesses | `static_assert(sizeof(SampleRecord) == 48)` | **scaffold/library** — the model is not asked |

This is why the scaffold is the load-bearing piece: it is the *only* layer that can make the exactness
class actually reliable. RAG and tuning lower the other two, but neither can fix a reasoning error on
byte layout.

## Why "scaffold first" is the multiplier

Shrinking the fill's surface doesn't just remove the exactness errors — it makes the other two
mechanisms more effective:

- the fill needs fewer facts, so **RAG has less to retrieve**;
- the fill task is smaller and more uniform, so **the fine-tune needs fewer examples** and a small
  model is more likely to nail it.

The three mechanisms are not three bolts; they are one system, and the scaffold is the part that makes
the other two cheaper.

## Detection: moving errors into the visible category

The gate and the tests exist so that a bad fill is caught, not shipped. The goal is not "the model
never errs" — it is that **the residual errors land in a category we can see**: "compiles but the
behaviour is subtly wrong" (tests and review catch it) instead of "wrong byte layout / won't compile"
(silent until it bites).

One consequence to take seriously: **"compiles and passes its own tests" is not correctness.** A model
can write a weak test that always passes, and we have already seen these — a `wait_for` on a ref that
is already idle proves nothing. Success has to be measured against a correctness signal — human
review on a held-out set, at minimum — never against the fill's own tests alone.

## The path, in phases (deadline respected)

- **Phase 0 — now.** Ship sen66-reader with the architecture as it stands. No re-architecture. Fix the
  specific storage/hub fills, get the four host tests green and a real chip build. Nothing new is
  introduced.
- **Phase 1 — shrink the surface.** Move record serialization and the other byte-exact bits out of the
  fill and into the scaffold/library. Highest leverage, lowest risk, and it is what actually retires
  the exactness failure class.
- **Phase 2 — data, then tune.** Once the fill's new (smaller) surface exists, generate a corpus of
  correct composition → fill pairs, filter them through the gate *and* a correctness review, and
  LoRA-tune a small model on what survives.
- **Phase 3 — decide by measurement.** Compare the tuned small model against the frontier model on
  held-out, never-seen compositions. Pick on compile rate, behaviour correctness, cost, and latency —
  not on hope.

The order is fixed: **scaffold → corpus → distill → tune → measure.** Tuning before Phase 1 would be
teaching a model to do the old, larger job — including the very bug we are eliminating.

## What "works effectively" means

These are the numbers to collect, not assume:

- a new composition of the same structure compiles **first-try at a high rate**;
- behaviour is **correct on held-out review**, not just "passes its own tests";
- a failure is **cheap** — one clear error, one retry, nothing silent.

The sweet spot is wherever all three are true at once, and that point is found by measuring, not by
argument. A reasonable first experiment: run the same fill many times on one design and classify each
failure as *knowledge*, *convention*, or *exactness*. The distribution tells us which layer moves next.

## What not to do

- **Don't make the scaffold generate everything.** At the limit that is a bespoke compiler, and it
  throws away the one thing the model is genuinely good at.
- **Don't invest in fine-tuning before Phase 1 lands.** Otherwise the corpus teaches the model to
  reproduce the exact bug we are removing.
- **Don't treat "compiles and passes its own tests" as correctness.** It is a necessary gate, never a
  sufficient one.

## Open questions (answered by measurement, later)

- How much behaviour can a small tuned model actually own reliably?
- What is the real first-try compile rate after Phase 1?
- How many correct examples does the tune actually need?
- Where is the sweet spot — local (small tuned model) or frontier (large model + strong RAG +
  scaffold)?

## The one-line summary

Deterministic code owns what must be exact, the model owns what only has to be reasonable, and a
deterministic gate owns the truth of both. The scaffold is the multiplier that makes RAG and
fine-tuning pay off — which is why the order is scaffold, then corpus, then tune, then measure.

