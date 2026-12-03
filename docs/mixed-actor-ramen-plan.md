# Mixed actor + ramen applications — plan

**Status:** not started (paused by request — saved for later).
**Owner decision:** one application may compose both `spire::Actor` units and
ramen stages; do **not** merge the two frameworks into one.

## Context

An application concept needs the actor pattern (interactive, command/event-driven
units that hold state) *and* ramen-style stages (high-rate data pumped through a
chain) in the same app. Today the tool pins one application to one framework:

- one app records one framework — `set(SPIRE_APPLICATION_FRAMEWORK actors|ramen)`
  (`application_spec.rs:80`);
- the per-unit kind is *derived* from it — `ApplicationFramework::unit_kind()`
  (`application_spec.rs:107`) — "the one thing the model does not get to choose";
- `validate` refuses a unit of the other kind: "Mixed applications are
  deliberately not supported **yet**" (`application_spec.rs:760-781`).

## What is already true (why this is cheap)

- `UnitKind::{Component, Actor, Stage}` and the full per-unit field set
  (`message`, `sends_to`, `pulls`, `pushes`, `uses`) already say everything a
  mixed app needs (`application_spec.rs:164-238`).
- The shared-value story is framework-neutral: `message` and `pushes`/`pulls`
  all resolve into one `components/messages/messages.hpp`
  (`templates/esp-idf/hints.md:153-160`).
- `actors` and `ramen` are already shipped sibling components, both in
  `FRAMEWORK_COMPONENTS` and treated as framework-owned, so `main/` can
  `REQUIRES` **both** with no new component.
- The Swift `Unit.kind` already decodes `component|actor|stage`
  (`ApplicationDesign.swift:193`), so the UI can already show a mixed unit list.
- The lifecycle convention is identical in both (`constructed → init() →
  shutdown()`), and both stand on `toolkit`'s `spire::Task`.

## What is missing

- The spec cannot *state* a mixed app (`ApplicationFramework` is an enum with
  only `Ramen` and `Actors`; `validate` refuses a foreign unit kind).
- The scaffold writes `main/main.cpp` **only for actors**: `application_main`
  returns `None` for ramen and for any mixed design (`idf_projects.rs:758-790`).
  Ramen wiring is currently written by the **fill**, guided by hints — not
  transcribed by the scaffold.
- There is no async↔sync boundary between the two concurrency models.

## Decisions

### D1 — the framework marker in a mixed app

- **Option A:** add `ApplicationFramework::Mixed` (`set(... mixed)`); keep
  `unit_kind()` authoritative only for the two single-framework cases; under
  `mixed`, `validate` allows both `Actor` and `Stage` units.
- **Option B:** drop the app-wide gate; make `unit.kind` authoritative always;
  derive the marker from the kinds present.
- **Recommendation: A.** The marker is read in several places
  (`declared_framework`, `framework_from_name`, the requires/hints/prompt
  dispatch); a third `mixed` value is the smallest honest state. Option B is a
  wider refactor for no immediate gain.

### D2 — is the ramen half of a mixed `main/` scaffolded?

- Today the actors wiring is transcribed by the scaffold because a model
  re-derived it wrong (`idf_projects.rs:744-750`); the ramen wiring is the
  model's job. A mixed `main/` would have a deterministic actor half and a
  `TODO` ramen half.
- **Recommendation:** scaffold the ramen chain too — add a `ramen_main`
  renderer symmetric to `application_main` (container, `>>` wiring, pump). The
  boundary is exactly the cross-file wiring the scaffold exists to transcribe.
  This is the largest new piece.

### D3 — the async↔sync bridge (the one new runtime piece)

- **ramen → actors:** a `Pusher<T>` hands off to `ActorRef<T>.send(...)`. The
  mailbox *is* the queue, so this is safe and non-blocking already.
- **actors → ramen:** an actor holding a `Pusher<T>` runs the downstream chain
  on the actor's task, so the actor's stack sizes the chain and it joins the
  synchronous graph.
- **Recommendation:** a named boundary unit per edge (value type = the shared
  `messages.hpp` type) + a host test. Take the queue boundary (mailbox) for
  ramen→actors and a one-value pump stage (`spire::Task`) for actors→ramen, so
  neither side inherits the other's stack semantics by surprise.

## Phases

1. **Spec can say "mixed".** `application_spec.rs`: add `ApplicationFramework::Mixed`;
   `as_str()`/`marker_line()`/`unit_kind()` handle it; relax the mixed-kind
   refusal (760-781); apply the ramen-cycle check to the *stage subgraph* of a
   mixed spec. `framework_from_name`/`declared_framework` (3157/3173) accept
   `mixed`; the requires dispatch (4925-4930) returns both `actors` and `ramen`.
2. **Deterministic ramen `main/` renderer.** `idf_projects.rs`: `ramen_main(...)`
   symmetric to `application_main`; reuse the existing `stage_unit_header` /
   `stage_unit_test`.
3. **Combined `main/`.** `application_main` (or a renamed `application_wiring`)
   emits actor spawns + ramen chain + the D3 boundary; `main/CMakeLists.txt`
   `REQUIRES` both frameworks.
4. **Prompts/gate follow the unit.** `framework_rule` (1646), the
   "already chosen and reviewed" hints (5620/5709/6334-6338), and
   `actor_unit_edit_request`/`stage_unit_edit_request` (8643/8842) key off each
   unit's own `kind` under `mixed`.
5. **Tests, end to end.** Spec tests (mixed accepted; single-framework + foreign
   unit still refused; cycle check on the stage subgraph only); scaffold test
   mirroring `a_ramen_application_gives_each_stage_its_own_component`
   (`idf_projects.rs:14162`) for a mixed design; a host test for the bridge in
   both directions.

## Tradeoffs

- D2 is the biggest cost and the biggest win (ramen wiring moves from "model's
  best effort" to "transcribed"). A minimum first cut can defer D2 and leave the
  ramen half as a fill-written `TODO`, but the D3 boundary should stay in the
  scaffold regardless.
- D3 is the only place with real semantics risk: each boundary edge chooses
  queue vs. stack. Naming that choice in the design (a boundary unit with a
  declared value type) is what keeps it reviewable.
