# Platform catalogue: the graph is the source of truth

This document records the design for moving the platform catalogue (boards, chips and
cross-targets) from "YAML on disk with the graph as a projection" to "the graph is the
record". It is the plan the implementation followed, and the decisions taken along the way.

**Where it landed: there is no catalogue file.** Phase 6 (below) removed the file layer
outright — there is no seed, no import, no one-time migration and no fallback. `boards/`
holds a board's **picture** and nothing else; the capability vocabulary's additions live on
a `capability_vocabulary` node rather than in a `capabilities.yaml`; and nothing in the
tree reads or writes a catalogue YAML file. The embedded grammar
(`spire-core/src/app_model/capabilities.yaml`, `include_str!`) stays: it is compiled in and
is the floor an overlay may only add to.

## The problem

Today the catalogue is read from files under `~/.spire/<app>/{boards,platforms,chips}/*.yaml`
on every startup and every lookup (`Platform::load_registry`, `Platform::from_registry`,
`capability_blocks_in`). The graph node is a *projection* of those files, rebuilt by
`BootstrapPlatforms`. Two stores for one fact means they can disagree:

- the files are the master, so an edit in the graph is lost on the next reseed;
- `capability_blocks_in` re-parses the file a second time to recover the blocks the flat
  property map cannot hold — one derivation, read twice, is not one answer;
- a fact whose origin was a YAML `# Source:` / `# CONFIRM from` comment is dropped by the
  YAML parse the moment the file becomes a projection.

## The target

- **The graph owns the catalogue.** Every board, chip and target is one node carrying the
  whole entry, including the capability blocks (`capabilities`, `realized`, `pins`,
  `companions`, `devices`) as the raw trees they were written as.
- **Display strings are derived, not stored.** `name`, `kind` (`board`/`chip`) and the
  `platforms/config` listing are computed from the node; they are never a second stored
  value.
- **Provenance is structured.** Facts carry their origin in a `provenance:` map keyed by a
  dotted fact path, rather than in YAML comments the parse cannot keep.
- **History is the graph's own.** A `platform_version` node is appended whenever an entry's
  content changes, mirroring `component_history` (versions, diff, rollback). Rollback is a
  revert (append the old content as the next version), never a reset.
- **Reads tolerate the lock being held.** Reading the catalogue must never fail because a
  write is in flight.
- **Seeding is create-if-missing**, once, so a graph that was edited is authoritative.
- ~~**Files become import-only.**~~ *Finished in Phase 6:* the files are gone. A capture
  publishes to the graph and nothing else, and there is nothing left on disk to import from.

## Decisions taken

1. **Model.** `Platform` carries `blocks: Option<serde_json::Value>` (raw capability trees)
   and `provenance: Option<Provenance>` (a `BTreeMap<String, ProvenanceEntry>` keyed by
   dotted path, each `{ source?, confirmed }`). `library_hints` is the authored prose the
   implementation prompt reads. *Superseded in part by decision 18:* the origin of a hint rides on
   the hint record (`LibraryHint { text, source?, confirmed }`) rather than on a
   `library_hints.<n>` key in the provenance map — the map indexes the capability blocks only, so
   no index into prose can be renumbered out from under a fact.
2. **Codec.** `platform_to_registry_json` / `platform_json_to_spire` round-trip `blocks`
   and `provenance` through the registry node properties (a JSON object value each), so the
   whole entry survives the graph boundary that used to drop the blocks.
3. **Storage.** `platform_history` mirrors `component_history`: `platform_version` nodes,
   idempotent append on fingerprint change, LCS line diff over the rendered catalogue YAML,
   revert-style rollback.
4. **No lock failures on read.** Readers fall back to the last good snapshot when a write
   holds the store lock.
5. **The display name is a property, not the node name.** The store keeps a platform node's
   `name` as its id (that is what a lookup and a relationship key on), so the label a person
   reads rides `display_name`; `platform_json_to_spire` prefers it and falls back to the node
   name. Without it a graph-sourced entry came back named `m5stack-core-s3`.
6. **One catalogue reader.** `platform_catalogue::load_catalogue` turns the graph's `Platform`
   nodes into entries (deduplicated by id, undecodable nodes skipped); `resolve`/`resolve_in`
   take a board's build facts from the **chip in the same catalogue** rather than the chip
   store, so a graph read never consults a file for half its answer.
7. **The seed attaches blocks once and appends versions.** `seed_platforms` reads each entry's
   blocks once onto the `Platform` (the payload, the version render and the fingerprint then
   read the same trees) and records a `platform_version` per entry after the bootstrap lands.
   A history write that fails is logged; it never fails the seed.
8. **A `Platform` node carries the schema it was written under.** `store_platform_entry` stamps
   `catalogue_schema = 2`. A node without it was written by the file-derived seeder — a flat
   property map, no capability blocks — so a seed may rewrite *that* one once; a node with it is
   the record and no seed touches it. Without the marker "the graph already has it" could not be
   told apart from "the graph has a projection of a file".
9. **One writer, two doors.** `BootstrapPlatforms` (the whole-file import) and `UpsertPlatform` (one
   entry) both store through `store_platform_entry`, which ensures capability nodes and inserts the
   entry's own node, `Pin`/`Device` nodes and edges. `UpsertPlatform` removes the entry's own nodes
   first (`remove_platform_entry`), so a rewrite cannot leave a pin, a part or an edge the entry no
   longer declares.
10. **Seeding is create-if-missing; reload is an explicit replace.** `SeedMode::MissingOnly` is the
    startup path (`platforms` the graph already holds are the record). `SeedMode::Replace` is
    `platforms/reload`, which re-publishes every entry through `platform_write::publish`. Two
    different requests, one mechanism each.
11. **A write publishes and writes no file.** `platform/write` and `platform/set_image` go through
    `platform_write::publish` (node, edges, version) and stop there: the catalogue is the graph, so
    nothing is rendered beside it. The YAML stores are the seed the graph imports from — once on
    startup (`SeedMode::MissingOnly`) and on request through `platforms/reload` (`SeedMode::Replace`)
    — and a file a capture wrote would be a second copy that can disagree with the record.
    `platform/set_image` still copies the chosen picture into the board store: the picture is the
    asset the screen draws and the entry carries its absolute path, and no catalogue YAML is
    re-rendered.
12. **A writer reads the entry as the graph holds it.** `platform_catalogue::entry_in` (no chip facts
    merged) is what a write starts from: `resolve` is for readers, and a resolved board published
    back would stamp its chip's `architecture`/`toolchain`/`sysroot` on the board node — the
    restatement the catalogue schema refuses.
13. **A render states only what the entry states.** `to_catalogue_doc` drops `architecture`,
    `toolchain` and `sysroot` when they are exactly their defaults, because the render is the
    version body on `platform_version` nodes: an ESP-IDF board's render that restated its chip's
    build facts would be a document the catalogue does not accept, so the chain would carry a body
    no reader could trust.
14. **A `via` edge is released by the caller that knows the declaration.** `via` runs capability →
    chip and records nothing about which entry declared it, so the graph-side writer cannot tell a
    stale one from another entry's. `platform_write::publish` releases the pairs the entry declared
    before and no entry declares any more.
15. **The synchronous lookup reads a store-keyed snapshot of the graph's last answer.**
    `Platform::load_registry` / `from_registry` are synchronous and hold no graph handle, so they
    answer from the catalogue the graph last gave an async reader — `Platform::publish_catalogue`,
    called by the seed's read-back (`seed_platforms`), by a write **after** it landed
    (`platform_write::publish`: the catalogue it read, with the entry it published in it), and by the
    two reader screens in the coordinator (`platforms/list`, `platforms/config`). The snapshot is
    keyed by the **store list** it is about (`Platform::stores()`), so a catalogue published for one
    `$SPIRE_PLATFORM_DIR` cannot answer a lookup about another: that is what keeps the env-scoped
    tests from reading each other's seeds, and it makes a snapshot left over from another catalogue a
    *miss* — a file read — rather than a wrong entry. `load_catalogue` deliberately does not publish:
    `platform_write::publish` reads the catalogue *before* it writes, and a publishing read would make
    the pre-write catalogue the process's latest answer. This is also what settles decision 4 for the
    synchronous readers — they never touch the store, so a write holding the store lock cannot make
    them fail; an async reader queues behind the write in the graph actor and waits rather than fails.
16. **A catalogue resolves against itself, through both doors.** `Platform::from_catalogue` (and so
    `from_registry`, and `platform_catalogue::resolve_in`, which is now that function) takes a board's
    build facts from the chip **in the slice it was handed**, never from the chip store.
    `Platform::build_facts` keeps the store read for an entry handed its own way; both go through one
    private `Platform::adopting`, so the rule is written once. Without this a snapshot entry would
    reach back to `chips/*.yaml` for half its answer — the second source this migration removes — and
    a chip living only in the graph would leave its board with empty build facts.
17. **One seed for both entry points.** The FFI startup seeds through
    `seed_platforms(SeedMode::MissingOnly)` like the CLI's `PlatformBootstrapPhase`, instead of
    building its own `BootstrapPlatforms` payload: the two cannot drift about attaching blocks once,
    create-if-missing, recording versions or publishing the snapshot.
18. **A hint carries its own origin: `LibraryHint { text, source?, confirmed }`.** `library_hints:`
    is a list of records, not a block scalar with `# Source:` comments — a comment is dropped by the
    parse and lives on no node, and a dotted `provenance: library_hints.<n>` key would index prose
    (editing a line silently re-points the origin, and no schema can tell). As a record the provenance
    is impossible to separate from its statement and `validate_doc` can hold it to a rule:
    **`confirmed: true` must name a `source`**. `source` with `confirmed: false` is the honest
    "confirm from this" state — not refused, and reported by `platform/validate` in `unconfirmed`
    beside `refusals`. `provenance:` therefore indexes the **capability blocks** only, and a key
    under `library_hints.` is refused by name. Both spellings are read (`LibraryHint::from_value`):
    a block scalar loads as one hint per non-empty line with no origin claimed, so an existing seed
    loads unchanged, and the export always writes the records — so a seeded entry's rendered bytes
    change once, which appends one `platform_version` for every entry that has hints.

## Phases

- **Phase 0 — model + codec (done here).** Add `blocks` and `provenance` to `Platform`,
  allow `provenance:` as a catalogue field, add `render_catalogue_yaml` /
  `parse_catalogue_yaml` / `to_catalogue_doc` / `blocks_from_doc`, and round-trip both
  through the codec.
- **Phase 1 — version history (done here).** `platform_history`: record/list/diff/rollback
  over the graph, reusing `component_history`'s diff types. The chain has a door:
  `seed_platforms` records a version per seeded entry once the bootstrap lands.
- **Phase 2 — reads from the graph (done here).** `platform_catalogue` is the graph reader and
  `platforms/list` uses it (falling back to the YAML seeds while the graph is empty); the
  synchronous `Platform::load_registry` / `from_registry` answer from the snapshot the async
  readers publish (decision 15), and a catalogue resolves a board's build facts from its own chip
  (decision 16).
- **Phase 3 — writes to the graph (done here).** `platform/write` publishes the entry
  (`UpsertPlatform` + `platform_write::publish`) and writes no file; `platform/set_image` reads the
  entry from the graph, copies the picture into the board store, sets `image` and publishes it —
  its line-based YAML edit is gone. Both tools are bound to the graph by
  `register_platform_write`, beside `register_platform_reload`.
- **Phase 4 — seeding is create-if-missing (done here).** `BootstrapPlatforms` seeds a node only
  when it is absent (or still a legacy file-derived node), so an edited graph is never clobbered;
  `platforms/reload` keeps the replace semantics as `SeedMode::Replace`.
- **Phase 5 — read paths and provenance guidance (done here).** `BoardFacts::load` (the
  `board/compat` check a design runs against a board) reads the catalogue through
  `Platform::load_registry` and takes the entry, its blocks and its chip from that one read, so a
  board captured into the graph is checked against what it says now rather than an older export; the
  create-project picker already reads `platforms/list`, which is the graph (Phase 2). Provenance is
  a record now (decision 18): the capture guidance for both a board and a chip teaches the
  `library_hints:` record form and the `provenance:` map instead of `# Source:` comments,
  `validate_doc` refuses a `confirmed` fact that names no `source`, and `platform/validate` reports
  the unconfirmed ones in `unconfirmed`.
- **Phase 6 — the files are gone (done here).** The last readers of the YAML stores were deleted,
  not deprecated: `seed_platforms`/`SeedMode`, `Platform::{load, load_directory, load_boards*,
  load_registry_in, chip_facts_in, device_platforms_in, stores, default_chip_dir,
  default_platform_dir}`, the file-based `capability_blocks_in`, `platform/validate { path }` and
  the `platforms/list` file fallback are all gone. Every add path that had been file-only has a
  graph/tool alternative: entries through `platform/write`, the vocabulary through
  `capabilities/add`. `platforms/reload` is a **read-back** (the catalogue and the vocabulary out
  of the graph), as are the CLI's `PlatformBootstrapPhase` and the FFI's startup read. The one
  thing still on disk is a board's picture, copied into `boards/` by `platform/set_image`. With no
  seed, a fresh store starts with an empty catalogue until entries are captured — an empty answer
  instead of a second one.

## Provenance, as it stands

A fact's origin is data, not a comment:

- a `library_hints:` record carries its own `source` and `confirmed` — never a `provenance:` key
  under `library_hints.` (refused by name);
- a `provenance:` entry keys a **capability-block** path (`pins.i2c.sda`, `devices.pmic.address`,
  `realized.media.camera`) to `{ source?, confirmed }`;
- `confirmed: true` must name a `source` (`validate_doc`, so the loader and `platform/validate`
  agree); `source` with `confirmed: false` is the honest open state, reported and never refused;
- a seed in the old block-scalar spelling still loads (decision 18);
- the configuration screen renders each hint with its origin (`Source: …` or `To confirm, from: …`)
  and decodes a prose block from an older core the same way the Rust reader does
  (`LibraryHints` in `ui/swift/Sources/SpireUI/Models/Platform.swift`).

## Invariants

- One authority per fact: the graph. There is no second record — no seed file, no export, no
  fallback read. `boards/` holds pictures; the vocabulary overlay is a graph node.
- A version chain is append-only; rollback appends.
- Reading never fails because a write is in flight.
- Nothing on the hot path re-reads the file it just derived from.
- A synchronous lookup answers from the graph's last answer, never a file. Before the graph has
  answered the catalogue is empty, which is the truth about what the process knows.
