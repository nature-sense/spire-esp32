# The stages of a composition

<!--
  A design note, and originally a **proposal**. Both halves of it have since been implemented: a
  `messages:` entry may declare a message **type** and its `fields`, and the brief states a message's
  structure in `contracts`, which the compose leg carries into that block (`promote_contracts`) — so the
  structure a brief decides is not retyped in the fill. Where this note and `docs/composition-format.md`
  disagree, that file is the reference.

  It lays out the stages a composition already passes through — the brief
  (`application_spec::brief_request`), the decomposition (`docs/composition-format.md`) and the fill —
  the contract-structured gap between the first and the last, and how that gap was closed. The three
  decisions the note opened with are collected at the end, with the fourth the promotion added.

  Every claim about the stages as they are today resolves under `crates/spire-esp32/`, so the note can be
  checked against the tree and corrected in the same commit as the code it describes.
-->

## The stages today

A composition already moves through three stages, each one narrowing the last:

| stage | artifact | what it holds | held to |
| --- | --- | --- | --- |
| 0 · the **brief** | `DesignBrief` (JSON) | the `description` read against six fixed points — `purpose`, `senses`, `acts_on`, `reacts_to`, `timing`, `missing` — each with a `said` (what the description says) and a `decided` (the reading where it is open), plus the **`contracts`** it decided: a message's name and the `fields` that cross the edge | structure only — the `requires` paths and the contracts' names; the prose is not checked |
| 1 · the **decomposition** | `composition.spire` (YAML) | names: units, mailboxes, edges, the kinds of a set, the fields of a declared type, resources, facets — plus prose `description`s carried verbatim | fully, by `validate` |
| 2 · the **fill** | generated `struct`s and `on_message` | the actual structure and behaviour, written by hand over stubs | by the C++ compile |

The rule that has kept the two structural stages clean is worth stating once, because the proposal below
only continues it: **prose is carried, never validated; structure is validated, never paraphrased.**
`description` travels verbatim from the file into a generated doc comment, and `validate` refuses to read
it; every structural field is parsed strictly and refused on the wrong type, with line and column.

## The hole between stages one and two

The brief already *decides the contract*. Its prompt tells the model to decide, in prose, the things a
description leaves open — and names the message structure among them:

> Your own proposals belong here too — the look of a screen, **the structure of a message**, the numbers a
> display shows — so the person reviews a concrete decision rather than being asked for one.

So the structure of a message is decided at stage 0, as prose. The decomposition (stage 1) keeps only the
*name* — `message: Reading` — and the structure evaporates. The fill (stage 2) then re-decides the structure by
hand, in C++, inside the stub the scaffold wrote:

```cpp
/// TODO: what a `Reading` is — the fields that cross the edge, as plain values.
/// Named by air_quality.
struct Reading {};
```

The same decision is made twice — once in prose that disappears, once in code — and the hand-off between
them keeps nothing but the noun. That is the gap this note proposed to close.

*(Closed, and not from the code side alone: the brief now states the structure itself, in `contracts`, and
the compose leg carries it into `messages:` before the design is validated. See "How the structure is
carried" below.)*

## The proposal: four stages

Insert one stage between the decomposition and the fill, and nothing else changes:

- **0 · the brief** — *as proposed*, unchanged: six points, `decided` prose, whose job is to *surface*
  decisions in English for a person to approve rather than to hold a design. **As built**, it goes one
  step further and holds the structure of a message (`contracts`) — because that is the one decision it was
  already making in prose, and the alternative is the fill making it again. See "How the structure is
  carried": the exception is narrow, and it is a *structure*, not a decomposition.
- **1 · the decomposition** — unchanged. The clean, deterministic YAML: *what exists and what talks to
  what*. Names, edges, kinds-as-names, resources, facets.
- **2 · the contracts** — new. The **structure** of every message, declared structurally in the same file,
  growing out of the `messages:` block that is there now. This is where the brief's `decided` structure lands.
- **3 · the fill** — unchanged, and narrower for it. `on_message` bodies, stage transforms, host-test
  cases. The *what* stays prose in the composition; the *how* stays code.

The invariant across all four: a later stage **refines** a name the earlier stage introduced, and never
re-decides it. That is checkable rather than aspirational — `validate` already enforces the one-namespace
rule over every declared name, and it would simply extend to the new field names. Where stages 0 and 2
both state a field's `type` and disagree, that is the invariant being broken out loud: the compose leg
refuses it and the repair turn settles it, rather than one of the two winning silently.

## The contracts stage

`messages:` used to be a set-only block. It now holds *every message, bare or set* — the same move `units`
makes by holding `component`, `actor` and `stage` in one list:

```yaml
messages:
  - id: screen_update              # a set — several kinds, one mailbox
    kinds: [Reading, Gesture]
    description: what the view answers — a reading to paint, or a gesture to turn the page.

  - id: Reading                    # a bare message, its contract now declared
    description: one particulate sample, as a plain value.
    fields:
      - { name: pm_2_5, type: uint16, description: "PM2.5 as a raw count, µg/m³" }
      - { name: pm_10,  type: uint16, description: "PM10 as a raw count, µg/m³" }

  - id: Gesture
    description: a tap to page, a long press to re-baseline.
    fields:
      - { name: kind, type: "enum(tap, long_press)", description: which gesture arrived }
```

A declaration is one of two things, and the block holds both: a **type** (`id`, `fields`, `description`)
and a **set** (`id`, `kinds`, `description`). The set *names* its kinds, so `Reading` and `Gesture`
above are each a kind of `screen_update` **and** a type in its own right — declared once, read in two
places, which is exactly the sharing a set exists for. A kind named but not declared stays a stub, just
as an undeclared bare message does.

The scaffold then writes `struct Reading { … }` with **real fields and their `///` comments**, and the
`TODO` in the header collapses to the two things the scaffold genuinely cannot know: the types the design
did not name, and the bodies the person must write. The brief's prose decision finally has a structural
home, so the fill is not re-deciding it.

## How the structure is carried

The block above is the *destination*. The way a brief's decision reaches it is `DesignBrief.contracts`:

```json
"contracts": [
  { "message": "Reading", "description": "one particulate sample, as a plain value.",
    "fields": [
      { "name": "pm_2_5", "type": "uint16", "description": "PM2.5 as a raw count, µg/m³" },
      { "name": "pm_10",  "type": "uint16", "description": "PM10 as a raw count, µg/m³" }
    ] }
]
```

A contract **is** a declaration — the same `MessageField` schema, the same optionals — so carrying it is a
move rather than a translation, and the two cannot drift into two spellings of one field. `validate_brief`
holds it to the rule a declaration is held to (a message name, field names that are identifiers, each
stated once), and `promote_contracts` runs on each parsed answer inside `compose_application`, **before**
`validate`:

- a message the composition **names but does not declare** gets the brief's declaration — fields in the
  brief's order, and the sentence that leads the generated type's doc comment;
- a message the composition **declares** is *refined*: a field only the brief names is added, an empty
  `type` or `description` is filled from the brief, and a field only the design names stays, because the
  decomposition is where the design refines;
- a message the composition **never names** is not declared: `validate` refuses a declaration nothing
  receives, carries or ports, so the brief's unused proposal stays in the brief rather than failing the
  design;
- a field whose `type` the two stages state **differently** is a **problem** for the repair turn, never an
  overwrite — a design that contradicts its own brief is a thing a person should see refused.

A contract is a **type, never a mailbox**: it names no unit, no edge and no board, and says nothing about
how many messages an inbox takes — a set's kinds are still the decomposition's to choose, so a contract
naming a set's id is refused with the kinds to choose between.

## Why this stays deterministic

The discipline that keeps `composition.spire` clean carries straight through, because the new stage is a
strict schema, not pseudo-code:

- **Structure is a schema at every stage.** `fields` is a list of `{ name, type?, description? }`; `name`
  is validated as an identifier, unique within its type; the type's own name stays unique across the
  design. The brief's `contracts` reuse that very list, so stage 0 and stage 1 cannot spell one field two
  ways. There is no free pseudo-code anywhere.
- **Prose is the only free region, and it is carried, not interpreted.** The brief's `decided` → the
  message's `description` → the field's `///`, verbatim, exactly as `description` travels today.
- **The record ties the stages.** `SPIRE.application.json` is already the generated record the fill reads
  back; the new fields serialize into it, so brief → composition → code share one name and one lineage,
  and the existing rule — a `composition.spire` that is there and does not parse is an error, never a
  fall-through — catches drift.

## The four decisions

Three decisions opened this note, and all three are taken; the promotion added a fourth.

1. **One file or two — decided: one.** The contract grows out of the `messages:` block in
   `composition.spire`, so a single diff shows the whole design and structure and prose cannot drift apart
   in two places.
2. **How much of a type system — decided: a hint, not a checker.** `type` is carried verbatim into the
   stub, unvalidated, because it is precisely the "fact about the device, the protocol or the screen" the
   fill owns. Only `name` (an identifier, unique within its type) and the message's own `id` are checked.
3. **How a set's kinds carry fields — decided: a kind is a declared type.** The `messages:` block holds
   **types** (`{ id, fields, description }`) and **sets** (`{ id, kinds: [<type names>], description }`),
   the way `units` holds components, actors and stages in one list. A set *names* its kinds, so a kind that
   is also some actor's bare message is declared once and referenced twice — the sharing a set exists for.
   A kind named but not declared stays a stub, exactly as an undeclared bare message does.
4. **Where the structure is decided — decided: in the brief, structurally.** The note originally left the
   brief untouched, and that was the half that did not close: a structure decided only in `decided` prose is
   retyped by hand in `messages:`. The brief therefore states it in `contracts`, in the declaration
   schema, and the compose leg carries it (`promote_contracts`) before the design is validated — one
   decision, one schema, one home per stage. What the brief still does **not** hold is anything that would
   make it a decomposition: no unit, no resource, no board, no edge, and no mailbox.

Both halves have landed, and they meet in the middle. The contracts block **has** the structure: a `messages:`
entry declares a type and its `fields`, `validate` holds the `id` and each field's `name`, and the scaffold
writes the members and their `///` comments into the stub. And the brief **states** it: `DesignBrief`
carries `contracts` beside its `said`/`decided` readings, and `compose_application` promotes them into the
block, so the structure a person reviewed is the structure that reaches the code. The gap this note opened with is
closed from both ends, and the fill no longer makes the decision a third time.
