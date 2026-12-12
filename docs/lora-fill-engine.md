# The LoRA fill engine

The eventual structure of in-app application authoring: a person describes an app,
spire-esp32 scaffolds it, and a **locally served, LoRA-tuned model** writes the
untyped half — the behaviour bodies — while the deterministic scaffold owns the
facts and the wiring. This note is the broader plan around that model: what it
is conceptually, the app it lives in, and the tracks that build it into
spire-esp32.

It rests on three things that already exist, so the plan is mostly working *with*
the tree rather than adding a new stack:

- **Local serving is solved.** `elrond` (Mac mini) runs Rapid-MLX, serving
  `qwen3.5-4b-4bit` (`mlx-community/Qwen3.5-4B-MLX-4bit`) over an
  OpenAI-compatible API at `http://10.0.10.131:8000/v1`, 262k context, 13–36
  tok/s decode. See `docs/rapid-mlx-lan-server.md`.
- **Role assignment is solved.** `~/.spire/spire-esp32/llm-profiles.json` holds
  named profiles and an `assignment` that points each role (`base`, `planning`,
  `coding`) at one, driven by the `config/*Profile*` and `config/setAssignment`
  doors.
- **The fill resolves its model through an LLM role.** Its rewrite round-trips
  go out as `LlmModelRole::Coding`, so pointing `coding` at a profile points the
  fill at it. (`fill_role`, by contrast, is a `SourceRole` — *which* source
  group the fill targets, not which model writes it.)

So "built into spire-esp32" is a config change plus a training step — a new
profile that is *base + adapter*, assigned to the fill's role — not a new
inference client.

The one idea:

> The product is not a trained model. It is a loop that makes each fill need
> less correction than the last, measured in `edits` per fill. The model is
> only the snapshot the loop happens to be holding.

---

## The concepts

**1. The fill is a compiler; the LoRA is a compiler that has seen the language.**
The untyped prose half has exactly one compiler — the fill model — and nothing
structural checks its output. A LoRA-tuned model is the same compiler, retrained
so the private language (the `ble` library, the actor framework, the composition
format) is *in its weights* rather than *re-said in its prompt*. It does not
make the model smarter; it moves declarative knowledge from "stated every time"
to "already known."

**2. LoRA is knowledge injection, not capability — and that is why it is small.**
The base already has the procedural skill (write C++, follow a JSON-step format,
reason about code). It lacks the *declarative* knowledge of this one environment.
LoRA injects exactly that, so the adapter is megabytes, rides on the base, and
inherits every base-model upgrade for free. You are not training a model; you are
writing the environment into one.

**3. Three homes, one move.**
Knowledge lives in weights (LoRA), prompt, or scaffold, at the cheapest reliable
home. The LoRA's arrival *shrinks the prompt*: the stable idiom now re-pasted
every fill — `SPIRE.md`, `composition_rules`, the negative examples — moves into
the weights, and the prompt slims to what is genuinely per-design. The scaffold
owns the facts (computed, never guessed); the LoRA owns the idiom (stable, never
re-stated); the prompt owns the variable (this design's specifics).

**4. The corpus is the LoRA's source code; training is compiling it.**
The corpus (composition → correct fill + the `why`) is to the LoRA what the
scaffold's templates are to the deterministic side. The `why` is the type system
of that source — it is what makes examples teach *rules*, not just cases. This is
why `docs/corpus-creation-plan.md` comes first: you cannot compile before you
have source.

**5. The product is the loop, not the model.**
The eventual app is a loop: author → scaffold + fill (LoRA) → human corrects →
correction captured → corpus retrains → next fill needs less correction. The
model is a *snapshot* in that loop. The app's value is making the loop turn, and
making each turn cheaper than the last — measured in `edits` per fill, not in a
benchmark score.

**6. Prove the corpus helps before training on it.**
EXAMPLES retrieval (the deferred half of R-C-T-F-R-E) is the cheap experiment:
put the corpus in the prompt as few-shot and measure whether `edits`/fill drops.
If few-shot does not help, LoRA will not either — LoRA is few-shot baked into
weights. This one experiment separates "the corpus carries signal" from "the base
is too small," and it must come before any training spend.

**7. The typed/untyped boundary is itself a product of the loop.**
Recurring corrections surface facts that should be *computed*, not *guessed* —
and those move into the scaffold (the `board.hpp` / `ble.hpp` move, the "three
entries" rule). So scaffold and LoRA are two halves of one engine: the scaffold
absorbs the most-stable facts, the LoRA absorbs the stable idiom, and the untyped
residue shrinks from both ends until only genuinely behavioural, genuinely
variable prose is left.

---

## The eventual app, in one picture

A person types what they want. spire-esp32 runs **brief → decomposition →
contracts → fill**, where the *fill* round-trips to elrond's Rapid-MLX serving
**base + adapter**. The scaffold writes the facts and the wiring; the tuned model
writes the bodies. The person corrects what is wrong; the correction commits to
git with a `why`; the extractor turns it into a corpus entry; the next training
run folds it into the adapter; the next fill needs less correction. Nothing in
the product ships a "trained model" — it ships a *role assignment* pointing at a
profile, and a loop that improves that profile.

---

## The plan — five tracks

### Track 0 — finish the deterministic cleanup (already next)

Emit the wire contract (`network.ble`) as a generated `main/ble.hpp`, following
the `board.hpp` precedent. Every fact moved into the scaffold is a fact the LoRA
never has to learn and the fill never has to guess — so this shrinks the training
problem *and* the runtime problem at once.

### Track A — the corpus (prerequisite)

Exactly `docs/corpus-creation-plan.md`: Phase 0 (two-commit discipline) → Phase 1
(the extractor → `corpus/*.yaml`) → Phase 2 (feed the consumers). Nothing
downstream starts until Phase 0 is producing entries.

### Track B — prove, then train

- **B0 · the few-shot experiment.** Wire the corpus into EXAMPLES retrieval and
  measure `edits`/fill. If it drops, proceed; if not, the base model is the
  problem, not the corpus.
- **B1 · data assembly.** Corpus entries → training pairs: prompt = composition +
  scaffold + fill, completion = corrected; the `why` supplies the negative rules.
- **B2 · training.** mlx-lm LoRA on elrond (or a bigger box) → adapter weights.
- **B3 · serving.** Load the adapter into the existing Rapid-MLX server
  (base + adapter path).

### Track C — integration ("built into spire-esp32")

- **C1** — add an `adapter` field to the LLM profile schema; a profile becomes
  base + adapter.
- **C2** — point the coding role at that profile via the existing
  `config/setAssignment` path (no new client).
- **C3** — slim the prompt as the LoRA takes over: retire `SPIRE.md`,
  `composition_rules` and the negative examples from the fill prompt, keep only
  per-design facts.
- **C4** — instrument `edits` capture (the fill records its model + adapter, and
  the correction diff size) so the loop is measurable.

### Track D — the upstream authoring stages (the AI's other home)

- **D1** — the brief screen + compose door + validate/repair loop (the "one
  loop"; Gap 0 of `docs/in-app-application-authoring.md`).
- **D2** — `decided` → `messages:` promotion (Gap 4). **Done**: the brief states a
  message's structure in `contracts` and `compose_application` carries it into
  `messages:` before the design is validated, so contracts stop being re-decided
  in the fill (`docs/composition-stages.md`, "How the structure is carried").
- **D3** — these stages inherit the same adapter as a side benefit, not a focus.

### Track E — the loop (ties it together)

Correction capture → corpus → retrain → remeasure. A retrain triggers when the
corpus grows by N entries or `edits`/fill plateaus. This cadence *is* the
product.

---

## Open decisions

1. **Base model.** `qwen3.5-4b` is the default — it is already serving, fits
   elrond, and drives an interactive loop at 13–36 tok/s. A coder-specialized
   base (Qwen2.5-Coder) is the likely upgrade but must fit elrond's RAM and
   exist as MLX 4-bit. Not a blocker; swappable behind the profile.
2. **Scope.** Fill-only LoRA first (highest value, no structural backstop);
   brief and decomposition share it later.
3. **Training location.** elrond first (the corpus is private, the box exists);
   an endpoint only if the 4B base proves insufficient.
4. **The "good enough" line.** Pick the `edits`/fill number that means "ship the
   loop" — the only success metric that matters.

## The one honest risk

LoRA cannot add capability. A 4B base may not have the procedural headroom to
write correct `on_message` bodies even with perfect knowledge. That is precisely
why **B0 precedes everything**: the few-shot experiment is the cheapest possible
test of whether the corpus has signal, and it fails fast into "bigger base"
instead of "more LoRA."
