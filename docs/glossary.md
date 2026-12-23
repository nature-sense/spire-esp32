# What these words mean

<!--
  The vocabulary of an ESP-IDF application, in the words the tool uses when it talks to the person
  building one. Written because the same noun can mean three things in this tree and a message that
  picks the wrong one is unanswerable: "component" is a directory, "design" is a file, "library" is
  the tree those directories live in.

  Every term here resolves under `crates/spire-esp32/`, so it can be checked against the code and
  corrected in the same commit as the code it describes:

  * `library` / `component` — `idf_projects::component_names`, `idf_projects::library_dir_of`;
  * `design` / `composition` — `application_spec::ApplicationSpec`, `idf_projects::COMPOSITION_FILE`;
  * `resource` and `via` — `application_spec::Resource`, `application_spec::ResourceVia`;
  * `source` and its three words — `application_spec::UnitSource`, `application_spec::reconcile_sources`;
  * `scaffold` and `fill` — `idf_projects::application_scaffold`, and the fill phase that follows it.

  The field-by-field reference for the design file is `docs/composition-format.md`; this file is only
  about what the words point at.
-->

Six words do most of the work, and each of them names a *thing on disk* rather than an idea.

| Word | What it is | Where it is |
| --- | --- | --- |
| **Library** | The tree of reusable components an application is built against | `idf/components/` in the library project |
| **Component** | One part of that tree — a driver, a sensor, a screen — as a directory with a manifest | `<library>/components/sd_card/` |
| **Design**, or **composition** | What the application *is*: its board, its units, its wiring, as a file a person writes and reviews | `composition.spire` in the application's root |
| **Resource** | A device the design says the application may reach — declared once, then `uses`d by the units that reach it | a `resources:` entry in the composition |
| **Scaffold** | The skeleton the tool writes: build files, the record, the units, and the wiring between them | the files a new project starts with |
| **Fill** | The actual logic inside that skeleton, written next (by a model or by hand) | `main/main.cpp` and the unit sources |

A **unit** is one entry in the composition: an actor, a stage, or a component the application uses.
Components are units too, which is why "the component `sd_card`" and "the unit `sd_card`" are the same
thing seen from two sides — the library's directory and the design's line.

## The two words that say where something comes from

A resource is reached one of three ways, and the design states which:

| `via:` | Means |
| --- | --- |
| `library` | A component this library carries — the ordinary case |
| `board` | The board's own support code reaches the part; no component of ours is involved |
| `published` | A managed dependency from a registry, declared rather than written here |

A *unit* states its `source`, and that word is about **the library**, not about the board:

| `source:` | Means | What the tool does |
| --- | --- | --- |
| `stub` | "This still has to be written" | writes a stub for the fill phase, and **does not wire it** |
| `existing` | "The library already has this" | wires it, so the application can reach the device |
| `published` | A registry dependency | declares the dependency — no header to include and no handle to hand in |

**The `existing` row is the whole reason the words matter.** Wiring — the code that hands a unit its
device — is written only for a component that already exists (`idf_projects::unit_devices`). So a design
that calls a component the library already carries a `stub` builds cleanly and silently cannot reach its
own hardware: the constructor is there and nothing calls it. The library is the fact and the design is
the claim, so when they disagree the library wins (`application_spec::reconcile_sources`), and the design
is told to catch up.

## The two words that are not synonyms for "file"

- **`composition.spire`** is the design, and it is the **source of truth**: a person edits it, a
  comment in it is theirs, and it is read back on every run. The tool will not render over a file that
  carries a person's edit.
- **`SPIRE.application.json`** is the *record* — generated from the composition, and rewritten
  whenever the two disagree. Nothing is designed in it; it exists so the fill phase, the graph and the
  dashboard read one spec instead of parsing YAML each. It opens with the reserved field
  `"generated": "written from composition.spire — do not edit"`, which `ApplicationSpec` does not
  declare and a parse drops: the JSON form of the component copy's `# generated — do not edit` comment.
