# How the corpus is created from ongoing work

The corpus is not something you go build — it is the trace of the hand work you
are already about to do, captured by a discipline and then structured by one
small tool. Every correction you make to a fill is one entry; you just have to
stop throwing the trace away.

The one idea:

> Every correction a person makes to a fill is one entry in the corpus. The
> corpus is **captured**, not generated.

---

## What one entry is

One **correction episode**: one composition, the tool's output before it was
touched, the corrected version after, the diff, and the reason. Concrete fields:

| field | source |
|---|---|
| `composition` | the design (input) |
| `scaffold` | the deterministic skeleton (scaffold phase) |
| `fill` | the model's draft (fill phase) |
| `corrected` | the verified version after hand work |
| `diff` | derived — `fill` vs `corrected` |
| `why` | **the human note**: what was wrong, the rule it violates, what changed |
| `gates` | which gates passed/failed *before* correction (compile, host test) |
| `feature_tags` | which idiom it exercises: actor, driver-wrap, ble write, stage transform, … |
| `tool_version` / `model` | so the trend is chartable |
| `edits` | size of the correction in lines — **the number that should trend down** |

The `why` is the only field that cannot be automated, and it is the one that
makes the corpus SFT-grade. Everything else is free.

## The capture mechanism — two commits per fill

The discipline that makes this zero-friction:

1. Commit the tool's output (scaffold + fill draft) as one commit — *the draft*.
2. Do the hand corrections.
3. Commit the corrections **separately** — *the fix* — with a message naming
   the failure.

Git already gives the `diff`; the two-commit boundary gives before/after; the
commit message gives the `why`. No new tooling is needed to start.

Commit-message template, matching the style guide's "do / don't / consequence"
structure:

```
fix(fill): <one line: what was wrong> — <the rule it violates>
```

Example: `fix(fill): init() probed the chip — the host owns the radio, not the
peripheral`.

## The `why`, made cheap

The `why` is human, and it is the part that would otherwise be skipped. To keep
it cheap:

- Write it **at correction time**, not later, when the context is cold.
- Reuse a five-way tag rather than free text: `api` (wrong API surface), `fact`
  (wrong product fact), `behavior` (wrong action), `test` (green but
  unasserted), `order` (right calls, wrong sequence).
- One line is enough; the diff supplies the detail.

## From git history to structured entries — the one small tool

Deferred until a handful of episodes exist: a capture tool that walks the commit
pairs and emits one structured `corpus/*.yaml` per episode — reading the
composition, the before/after trees, the diff, the commit message, and the tags.

Until then the discipline alone is sufficient, because git preserves everything
and the extractor can be written retroactively. The extractor is what turns "git
history" into "a corpus you can feed to retrieval or training."

## What the corpus feeds — three consumers

1. **EXAMPLES** — the deferred half of the R-C-T-F-R-E restructure. The corpus
   *is* the EXAMPLES body, retrieved at fill time so the model sees "a fill like
   this one was corrected like this."
2. **SFT / LoRA** — the before/after pairs are positive+negative training data:
   prompt = composition + scaffold + fill, completion = corrected; the `why`
   supplies the negative rule. The pipeline that compiles this corpus — prove it
   as few-shot, assemble the pairs, train the adapter, serve it — is
   `docs/lora-fill-engine.md`.
3. **Scaffold feedback** — recurring corrections reveal facts that should move
   into the deterministic scaffold (the `board.hpp` / `ble.hpp` move). Rule of
   thumb: **if the same correction appears in three entries, the scaffold should
   have emitted it.**

## The metric it unlocks

Chart `edits` per fill over time. The entire point of the loop is that this
number trends down. Autonomy is not a boolean — it is the asymptote of that
line. The corpus is what lets you *see* whether the tool is actually learning,
instead of hoping.

## Phasing

- **Phase 0 — today, zero code.** Adopt the two-commit discipline + the
  template. Apply it to the two apps about to be fixed. Output: a handful of
  episodes in git.
- **Phase 1 — the extractor.** A small tool (or a `spire-esp32` subsystem) that
  turns commit pairs into structured `corpus/*.yaml`. Output: a queryable
  corpus.
- **Phase 2 — the loop.** Wire the corpus into EXAMPLES retrieval and/or
  assemble SFT data. Justified only once Phase 1 shows a non-trivial corpus.

## Open decisions (pick before Phase 1)

1. **Where it lives** — in-repo git history is enough to start; a separate
   corpus repo/store only matters at scale or if the corpus should live outside
   the product repo.
2. **Enforcement** — convention first (a documented rule); add a commit-msg hook
   that refuses a blank `why` only if entries start coming in silent.
3. **Granularity** — one entry per correction commit (recommended), not per file
   or per whole app.

---

## The checklist

Before a correction commit closes:

1. Was the tool's output committed **before** the hand work began?
2. Does the correction commit name **the failure** in its message?
3. Does the `why` use one of the five tags — `api` / `fact` / `behavior` /
   `test` / `order`?
4. Is the correction small enough to be a single `why`? (If not, split it.)
5. Did the entry get its `feature_tags` — which idiom did it exercise?

If 1–4 are "yes", the episode is captured and the corpus grows by one. A
correction that leaves no trace is a correction the tool will have to be taught
twice.
