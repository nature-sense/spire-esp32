# The refill's permission is the refill's, not the fill's

Status: **Proposed — Phase 20.** Written against `3deefd0`, after Phase 19 landed and every gate in its
table was re-measured on the committed tree. Line numbers are the ones the plan was written against.

This is the first item of `PROVENANCE.md`'s Phase 19 "what is still not true" list, stated there as an
open question rather than a boundary: *"a gap in a locked file stays a person's … the honest question
that leaves is whether that lock is too coarse; this phase answers 'not yet', because loosening it
changes what a **fill** may write."* This plan is the answer that comes after "not yet", and its whole
argument is that loosening it for a **refill** changes nothing a fill may write.

## The problem

One permission, read by two doors. The scaffold's `structural_files` says what a `fill` may not write,
and `main/main.cpp` joins that set the moment the scaffold finishes the wiring:

| Where | What it decides | The rule |
| --- | --- | --- |
| `project_creation.rs:2455` | what a **fill** may write | a path is denied if it is a `structural_file` (or under one), or outside every `fill_root` |
| `generic_helpers.rs:1218` | what a **refill** may rewrite | the same two rules, applied before a model is asked (`:1232` and `:1237`) |

The rule is right for the fill. It was chosen for the fill —
`main_is_locked_only_when_the_scaffold_finished_it` (`idf_projects.rs:14411`) exists because a fill
re-derived the wiring and came back wrong three ways in five files, and `main_wiring_complete` (`:742`)
is the five facts that say the scaffold finished the file so a model no longer has to guess at it.

Applied to a refill, the same rule refuses **the one file the refill is built for**. `spawn_argument_gaps`
names `main/main.cpp` and nothing else; `unopened_bus_seams` and `invented_bus_seams` scan every file
under `main/` and name whichever one declares the handle — which is `main/main.cpp` wherever the scaffold
wrote the placeholder, since `board_facts_block` (`idf_projects.rs:1469`) is the only writer of one. See
`coordinator.rs:9555`–`9578`. In a *finished* tree — the one a person ships — `main/main.cpp` is
structural, so every gap that names it lands in `unrepaired` and the door hands back the sentence a
person with an editor was already holding.

That the tree is finished does not mean its wiring still agrees with its design. The four ways it stops
agreeing are all ordinary, and all of them end at `main.cpp`:

- a **component under the tree gains a constructor parameter** (a library update,
  `component_backfill`); `spawn_argument_gaps` holds the call to the header's arity
  (`idf_projects.rs:6850`), so the gap is `main/main.cpp:NN`, and the fix is one line in a file the door
  will not touch;
- a **person edits `composition.spire`** between rounds — the supported way to change a design — and the
  tree's wiring is now a design behind;
- **a check learns to see a new structure** in the wiring, which is how this codebase has arrived at
  `invented_bus_seams` and `spawn_argument_gaps` themselves: a tree that was clean when it was built is
  a gap the door now reports and cannot repair;
- a **person's own edit** to `main.cpp`, which is the case the lock was never about.

## What is already true, and why it bounds the change

The lock is a **file-level** rule. The protection it buys is **content-level**, and the content-level
half already applies to every write a refill makes:

- `prepare_filled_source` (`idf_projects.rs:7094`) is the one normalizer both legs call, and for
  `main/main.cpp` it runs `reconcile_spawn_calls` (`:7209`) — every `spawn` argument list put back in
  the order and with the parameters the **scaffold** passed — and `restore_opened_bus_handles` (`:7377`)
  — every handle the fill left value-initialised put back to the scaffold's own `board::open_<id>()`
  line. Those are exactly the three things the lock's doc comment names as protected (`:723`–`:724`):
  the spawn order, the constructor arguments, the board seam;
- the round is judged by re-running the caller's own check, and kept only when the gap count **strictly
  falls** (`coordinator.rs:10073`); otherwise the bytes are put back and the refusal stands (`:10076`);
- the door refuses to build a tree that still carries gaps, so a refill that broke the wiring cannot be
  built by either caller.

So the file-level lock is the coarse member of a set whose other members are already content-level. This
plan moves that one member to the same grain — and adds the one content-level guard the normalizer does
not yet carry.

## The model

**One predicate, no new field, no wire change.** The class of file a refill may rewrite and a fill may
not is recognisable from what is already in the stored spec:

```rust
/// The one class of locked file a **refill** may rewrite and a **fill** may not: the scaffold's own
/// transcribed wiring — its **entry point**. A structural C++ source **directly inside** a fill root
/// (`main/main.cpp` in an IDF application), recognised by what it is rather than by a field added to
/// the stored spec, so every tree scaffolded before this phase is repairable by it.
fn transcribed_source(relative: &str, fill_roots: &[String]) -> bool {
    let Some((dir, name)) = relative.split_once('/') else {
        return false;
    };
    let source = matches!(name.rsplit('.').next(), Some("cpp" | "cc"));
    let at_root = !name.contains('/');
    let known_root = fill_roots
        .iter()
        .any(|root| root.trim_end_matches('/') == dir);
    source && at_root && known_root
}
```

and `composition_refill_plan`'s lock test becomes:

```rust
let locked = !transcribed_source(&relative, fill_roots)
    && structural_files.iter().any(|structural| { /* unchanged */ });
```

The predicate's three halves are each doing work, and each exclusion is on purpose:

- **a source, not a header.** A header is the declaration `spawn_argument_gaps` holds the call site to
  (`constructor_arities`). A refill free to rewrite it could move the target instead of the call, which
  is the one repair that makes the tree agree by weakening what it agrees with. `main/board.hpp` is
  structural, C++ and under a fill root, and stays locked: its buses and addresses are the board
  report's, not a model's;
- **directly inside a fill root — nothing deeper.** "Directly" is not a proxy for anything: the scaffold
  writes its entry point in `source_dir`, and `ScaffoldOutput.source_file` is `main/main.cpp`
  (`idf_projects.rs:892`). Without that half, two files the scaffold also locks would slip through —
  `components/messages/src/messages_compile_check.cpp` (`:3398`) and
  `components/messages/test/messages_test.cpp` (`:3410`), both structural `.cpp` under `components/`.
  They are a compile check and a set of assertions about declarations, and neither is wiring a
  composition gap could name;
- **what the predicate leaves** in an IDF application is `main/main.cpp` and nothing else, which is the
  property the whole phase is safe on: `main/` holds `CMakeLists.txt`, `idf_component.yml`, `main.cpp`
  and `board.hpp`, and `components/` holds only per-unit directories (`:775`–`:817`, `:3385`–`:3451`). It
  is worth pinning as an assertion rather than trusting: the unit test below lists the locked files it
  must *not* unlock.

The `ramen` equivalent needs nothing: `application_main`/`ramen_main` writes the same file, and
`main_wiring_complete` already keeps a `ramen` chain's `main.cpp` writable (`:739`–`:741`), so the
predicate is a no-op there — a tree that was never refused keeps being repaired.

## Move 2 — the guard that replaces the file lock

A refill into the transcribed source is written only if the answer keeps what the scaffold decided:

```rust
/// The scaffold's own `spawn` calls and opener assignments, as the pair of sets an answer to a refill of
/// a transcribed file may not change: the `scheduler.spawn<…>` template arguments, and the
/// `board::open_<id>()` tokens.
fn protected_wiring(content: &str) -> (BTreeSet<String>, BTreeSet<String>);
```

and in `refill_composition_gaps` (`coordinator.rs:9836`), beside the `prepare_filled_source` call, for a
target the predicate unlocked:

- the **set of `scheduler.spawn<…>` template arguments** is unchanged — a unit removed from the wiring
  is not a repair of a gap that named one line;
- the **set of `board::open_<id>()` tokens** is unchanged — which call returns a handle is the board's,
  and `restore_opened_bus_handles` only puts back the `{}` placeholder, not a substituted opener;
- a disagreement is `refused`, with the path and the token it removed, and **the file is not written** —
  so it lands in the same list as a rewrite that did not parse (`:9949`), and the round's verdict is
  unchanged.

This is deliberately a *set* comparison and not a per-line one: what a repair legitimately does is change
the arguments on a line, and holding it to the scaffold's bytes per line would refuse the only write it
was asked for. Argument-level agreement is `spawn_argument_gaps`' business, and it re-runs as the round's
own verdict.

Two things about where it sits, because both were decided while writing it. **The readers stay in
`idf_projects.rs`**: `spawn_calls` and `scaffold_openers` already know how the scaffold spells a `spawn` and
an opener, and a second walk over the same text in `coordinator.rs` would be a second opinion about the
scaffold's own spelling — so `protected_wiring`/`wiring_removed` are `pub(crate)` beside
`prepare_filled_source`, and the coordinator keeps only the call and the refusal. And `before` is the file
**as it stands**, not `spec.files`' stored copy: a tree is repaired against the wiring it carries, and
comparing with the copy would refuse every answer to a file a person had already edited legitimately — for
a unit removed by hand, forever.

## Move 3 — the test the phase exists for

Every refill test today is written on a tree the scaffold did **not** finish: the fixture uses
`examples::PM25_METER` with `sps30`/`sht20` as `stub` drivers, which is exactly what keeps
`main/main.cpp` writable (`idf_projects.rs:742`, `:14430`). So Phase 19 measured the half of the
population where a fill could already write the file. The other half is the tree a person ships.

| Test | What it pins | The failure it catches |
| --- | --- | --- |
| `the_refill_unlocks_the_scaffolds_source_and_nothing_else` (`generic_helpers.rs`, unit) | `main/main.cpp` locked **and** `fill_roots: ["main","components"]` is a target; `main/board.hpp`, `main/CMakeLists.txt`, `components/sampler/CMakeLists.txt`, `components/messages/src/messages_compile_check.cpp`, `components/messages/test/messages_test.cpp` and `composition.spire` are `unrepaired` | a predicate that reads "structural is repairable" instead of "the scaffold's entry point is", which would hand a model the board facts, the manifests and the compile check |
| `a_finished_tree_repairs_the_source_the_lock_kept_from_the_fill` (integration) | the **locked** fixture — `source: existing` drivers plus the board report that closes the shared I²C bus (`idf_projects.rs:14438`–`14491`), with a `spawn`'s peers swapped: `rewritten: ["main/main.cpp"]`, `unrepaired: []`, the gate opens (`phase: "build"`), the file is the model's answer after `prepare_filled_source` | the whole phase: the finished tree, which is the one a person ships, is the one tree the refill refuses |
| `a_round_that_drops_a_spawn_is_refused_and_the_file_left_alone` (integration) | an answer that removes a `spawn` is not written: `refused` names the path and the removed token, `rewritten: []`, the file is byte-identical, the refusal stands on the gap it had | the guard being advisory: a lock replaced by a check that reports but still writes |
| `a_round_that_moves_the_boards_opener_is_refused_and_the_file_left_alone` (integration) | an answer that points one handle at the other's `board::open_<id>()` is refused the same way, and `refused` names the opener it replaced | the second half of the guard: an answer the *compiler* would reject but the syntax gate accepts, written into a file that is then a board fact rewritten |
| `a_refill_may_change_arguments_but_not_the_scaffolds_wiring` (`idf_projects.rs`, unit) | the guard's own grain: swapped peers, renamed handles and a wrapped template list are silent; a deleted `spawn`, a substituted opener, an **added** unit and a file with no wiring behave as documented | a per-line comparison, which would refuse the repair it was asked for; and a guard that refuses an added unit, which would refuse a repair for a gap that asked for more wiring |

The header half of the predicate is pinned where the predicate lives, and that is a finding rather than a
shorthand: **no check emits a gap that names a header.** `spawn_argument_gaps` reports the call site,
`unopened_bus_seams` reports `main.cpp`, and the board report's problems are not composition gaps — so a
door-level test of "a locked header is not written" would have to fabricate a gap list the running check
can never produce, and would be measuring the fixture. `the_refill_unlocks_the_scaffolds_source_and_nothing_else`
asserts the whole locked set in one call, and `a_gap_in_a_locked_file_is_reported_rather_than_rewritten`
now uses `main/board.hpp` as its subject — the file the exception deliberately does not reach.


No `ui/swift` test belongs to this phase, and that is a claim rather than an omission: the sheet's
request, its `maxRounds: 2`, its `refill` report and its log line are unchanged. If a Swift test changes,
the phase changed the wire and PROVENANCE has to say so.

## What this phase will not do

- **Not the fill's guard.** `project_creation.rs:2455` keeps `structural_files` exactly as they are. A
  fill still cannot write `main/main.cpp` in a finished tree, which is the prevention the SEN66 run
  bought; this plan only says a *repair* is a different authority;
- **not `main_wiring_complete`.** Flipping it off would re-open the fill's door to the wiring, and the
  whole reason the lock exists is that a fill re-derived it wrong;
- **not a new field in the stored spec.** A `repairable_files` on `ScaffoldSpec` would change the structure
  of a record already written beside every existing tree, and a record whose structure moved is a permission
  nobody can read — the same boundary Phase 19's second bullet already refuses to cross;
- **not a header unlock.** A construction gap whose only fix is in a declaration stays a person's, and
  the answer says so in `unrepaired`. If that turns out to be the next wall, it gets its own phase;
- **not Boundary 2 or 3.** A tree with no stored spec is still repaired not at all, and the build door's
  refill is still not on the wizard's path. Neither is touched by a permission change.

## Gates

The same table as Phase 19, re-measured on the committed tree rather than inherited:

| Gate | What it must say |
| --- | --- |
| `cargo test -p spire-esp32 --lib` | 764 + the new unit tests, 0 failed, 7 ignored |
| `cargo test -p spire-esp32` (every target) | every result `ok`, 0 failed, `EXIT 0` |
| `cargo test -p spire-esp32 --test composition_refill_tool_tests` | 6 + 3, 0 failed — the locked fixture is a real scaffold, `CMake` and all |
| `cargo clippy -p spire-esp32 --lib --bin spire-esp32` | none in `generic_helpers.rs`; in `coordinator.rs` only the three long-standing lints (at `:443`, `:2805`, `:3784` before this phase's lines move them) |
| `rustfmt --edition 2021 --check` | clean on every line the phase writes, in `generic_helpers.rs`, `idf_projects.rs`, `coordinator.rs` and the test. It is **not** a whole-file gate on `idf_projects.rs`: six hunks there (`:7354`, `:7576`, `:14597`, `:14606`, `:14823`, `:14860`) predate this phase and are left alone, which is checked by running the same tool on `git show HEAD:`'s copy |
| `swift build` / `swift test` in `ui/swift` | 165 tests, 0 failures — unchanged, and that is the point |
| rendered trees, goldens | untouched: no scaffold output and no golden changes, because no scaffold changes |

## What it costs, stated before it is spent

Three files of production code — `generic_helpers.rs` for the predicate, `idf_projects.rs` for the guard
(`protected_wiring`/`wiring_removed`, beside the token readers they share with the normalizer) and
`coordinator.rs` for the call and the refusal — and the docs that state the permission: the refill bullet in
`docs/in-app-application-authoring.md` (`:380` is the sentence this plan is a correction to; `:389` is the
note that points here), `docs/end-to-end-workflow.md` §6.5, and a Phase 20 section in `PROVENANCE.md` whose
"what is still not true" list shrinks from three items to two.

The plan's own claim, once it lands, is the sentence Phase 19 could not write: **a gap in the scaffold's
own source is repaired in a finished tree, and a gap in anything else the scaffold wrote is still a
person's.**

