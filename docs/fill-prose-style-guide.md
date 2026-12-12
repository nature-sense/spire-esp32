# How to phrase the fill prompt

This is the style guide for the prose that tells the model how to fill a scaffolded
project. The prose is read by a model that has **never seen the design, the library,
or the failure you are trying to prevent**. It knows the libraries and nothing about
your intent. Every sentence here exists to stop a specific failure that was actually
observed — the comments at the site of each rule in the source record which one.

The one idea:

> Every sentence in a good fill prompt does one of three jobs, and nothing else:
> it **states a fact** the model must copy, it **states a rule** the model must follow,
> or it **names the failure** that rule exists to stop.

If a sentence is none of those three, cut it.

---

## The six sections, and what each one is for

The prompt is read by its headings — **ROLE · TASK · FORMAT · CONTEXT · RULES ·
EXAMPLES** — in that order. Each heading has exactly one job. New prose goes into one
of these six, never into "the prompt in general".

| Section | Its one job | Anchor |
|---|---|---|
| **ROLE** | Who the model is, and the single bound on it. | "You are filling an already-scaffolded ESP-IDF project. The structure is LOCKED." |
| **TASK** | The goal, and a pointer to where "how" and "with what" live. | "Implement the goal INSIDE the existing skeleton… FORMAT says what an answer looks like; RULES says what you may touch." |
| **FORMAT** | The output structure, stated once, with a concrete example. | "the `<>` above marks where a file's source goes — it is the STRUCTURE of a step, never content." |
| **CONTEXT** | **All the facts**: locked structure, framework, reviewed design, headers, library hints. | The wire contract block and "THE COMPOSITION IS THE ARCHITECTURE". |
| **RULES** | What may be touched, and the hard constraints (concision, never-loop). | "You may write files ONLY under the fill roots… Declare each dependency exactly ONCE." |
| **EXAMPLES** | A worked file. Empty today; the retrieval corpus is the deferred half. | Dropped when empty, because "a heading with nothing under it states a fact of its own that is not true". |

**When you are not sure how to phrase something, ask which section it belongs in.**
"The sensor must be an actor" is a CONTEXT fact. "Only write under `fill_roots`" is a
RULE. "Answer as JSON steps" is FORMAT. A sentence that fits none of the six is a
sentence the model will ignore.

---

## How to phrase a **fact** — literal, never paraphrased

A fact the model can copy beats a description it can paraphrase, every time. Every
fill failure in this project was "the fact existed, but was described instead of
handed over."

### Give bytes, not the string

The phone addresses a BLE characteristic by its **on-air bytes**. The design stores
the UUID as a string like `5e670000-0000-4000-8000-000000000010`. Hand the model the
string and it reverses the bytes *wrong* (drops the `0x80`/`0x40` version and variant
bytes). So the prompt hands over the finished bytes and says *copy them*:

> `ble::Uuid::from128(...)` over these 16 bytes **in on-air order**
> (`0x10, 0x00, …, 0x67, 0x5E`); the string's own order is a *different* UUID that no
> phone matches.

The rule of thumb: **if a value can be computed in Rust, compute it in Rust and paste
the result into the prompt.** The model is the worst place to do the computation.
`on_air_uuid_bytes`/`uuid_clause` exist because the model got the bytes wrong.

### Separate "the library's" from "the product's"

The fill kept writing `peripheral_->notify(...)` with no service, no characteristic,
no UUID. The design had said all four; the prompt never said *which facts are the
product's and which are the mechanism's*. Draw the line in one sentence:

> None of it is the library's: `ble` provides the mechanism, while the service and its
> UUIDs are this product's facts, so they are used **exactly as written here** and
> never re-derived or renamed.

Reuse this for every external-facing contract (BLE, MQTT topics, register maps, CAN
IDs): say what the library provides and what the product owns, and forbid re-deriving
the latter.

### State the structure **and the reason for the structure**

Prose in `SPIRE.md` does not just say "call `set_on_write` before `add_characteristic`"
— it says why, because the model obeys a reason better than a bare command:

> its `set_on_write` called **before** `add_characteristic` (which keeps a copy), then
> `add_characteristic(service_uuid, …)` for each, `on_link_change(...)`, and one
> `start(device_name)` — `add_characteristic` only *records*.

The parenthetical "(which keeps a copy)" is the whole reason the order matters. Attach
the reason to every rule whose order matters.

---

## How to phrase a **rule** — name the failure it stops

Every rule in this project follows one structure:

> **do the right thing — the wrong thing is *named*, and so is what it cost.**

Three real examples:

> Write every unit with the framework's own idiom… **not** a bare FreeRTOS
> `while (true)` task — a live run was handed the reviewed decomposition and answered
> with one flat poll loop.

> A unit whose header offers only `probe()`, `run()` has no read API yet: write the
> `TODO`… and do not invent `read(...)`, `push(...)` — a call the library does not
> declare is a file that does not compile.

> `ble::Host` is abstract: a test that constructs one does not compile.

Each one has the correct action (**bold**), the wrong action (also **bold** or quoted),
and the concrete consequence (drives nothing / does not compile / matches no phone).
When you are staring at a blank rule, fill in this template:

> **Do** `________`. **Do not** `________` — a `________` that does is a `________`
> that `________`.

---

## How to phrase a **seam** — "an X takes a Y… and the Z stays the application's"

Seam sentences are the ones that trip people up, because they are declarative
statements of architecture, not commands. The pattern:

> **An X takes a Y, the way a Z takes a W — and the R stays the application's.**

Three from `SPIRE.md`:

> A driver takes a bus handle, so the application opens the bus.

> A peripheral takes a host, the way a driver takes a bus — and the radio stays the
> application's.

> A component holds a device or an algorithm, and nothing else. It knows no pins, no
> addresses, no `Task` and no framework.

Why these work:

1. The first clause says what the thing **is** (an actor holds a peripheral; a driver
   holds a bus handle). It is a fact, not an instruction.
2. The second clause states the **ownership** consequence — who constructs it, who
   outlives whom.
3. The **"knows no X" list** is a negative-space definition: it forbids a whole class
   of wrong moves (pins, addresses, tasks, framework) in one short list.

To write one: name the thing, name what it *holds*, name what it *must never know*,
and name who owns the thing it holds.

---

## The test rule — a rule about code is best given **as code**

Tests are where the model fails most, so the rule is concrete to the point of being
source. The progression that finally worked:

1. A prose rule existed ("use `ble::test::FakeHost`") and was **ignored**.
2. The fix was the exact lines, copyable, plus the reason:

```cpp
#include <ble_host.hpp>   // resolves to ble/test/ble_host.hpp on this target
ble::test::FakeHost host;                                    // the concrete fake
auto hub = scheduler.spawn<messages::HubInbox, hub::Hub>(    // the constructor's own
    "hub", 4096, 5, tskNO_AFFINITY, host);                   // arguments, in order
```

> `spawn` forwards its trailing arguments to the constructor unchanged, so the test
> passes exactly the parameters that constructor declares… The test is the second
> caller of that constructor and the first one to fail.

A rule about code is best given as code: the model can copy three lines instead of
composing them. Prose is for the reason; code is for the fact.

---

## Worked example — the UUID bytes

This is the canonical failure → diagnosis → fix, and every other rule is a special
case of it.

**The failure.** The fill was told the design's UUID string
`5e670000-0000-4000-8000-000000000010` and wrote:

```cpp
ble::Uuid::from128({0x5E, 0x67, 0x00, /* … */ 0x10});
```

It reversed the bytes in string order instead of on-air order, and **dropped the
`0x80`/`0x40` version and variant bytes**. The firmware compiled, the peripheral
advertised, and no phone could ever match it.

**The diagnosis.** The prompt handed over a *description* (a string) and left the
*computation* (reverse to on-air order, keep version/variant) to the model. The model
computed it wrong, and nothing downstream disagreed, because the prompt never carried
the correct bytes to disagree with.

**The fix.** Stop describing the fact and hand it over. The bytes are derived in Rust
(`on_air_uuid_bytes` reverses them; `uuid_clause` renders them), and the prompt says:

> `ble::Uuid::from128(...)` over these 16 bytes **in on-air order**
> (`0x10, 0x00, …, 0x67, 0x5E`); the string's own order is a *different* UUID that no
> phone matches.

**The rule.** *If a value can be computed, compute it where it is a loop and paste the
result.* The model is the worst place to do the computation.

---

## What **not** to write — the failure catalogue

1. **Vague advice** — "implement the design well." The model invents. Say *what*, as
   a fact.
2. **A description where a literal fits** — "a UUID" instead of the 16 bytes. Compute
   it and paste it.
3. **A rule with no failure named** — "be careful with order." Say *what broke* when
   it was out of order.
4. **A dangling sentence** — the TASK line was once "…to implement the goal inside the
   existing skeleton", a sentence with no subject, floating after a code example. Give
   every sentence a subject and a section.
5. **A heading with nothing under it** — an empty EXAMPLES section *states a fact that
   is not true*. Drop empty sections.
6. **A sentence that fits none of the six headings** — that is the signal it is vague.

---

## The checklist

Before a sentence goes into the prompt:

1. Which of the six sections does it belong in? (If none — cut it.)
2. Is it a **fact** I can make literal (bytes, code, a constructor structure) rather than
   describe?
3. Does it **name the failure** it prevents, and the consequence?
4. Does it give the **reason** when the order of operations matters?
5. Is it **positive + negative** ("do X, not Y")?
6. Could a person read just this section and **audit** whether the fill obeyed?

If 2–6 are "yes" more often than "no", the prompt will do what you want. The source
prose passes this checklist every time — that is why it reads like an engineer wrote
it, and not like a consultant did.
