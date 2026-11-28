# The component contract: where Phase 3 stands

<!--
  A state record, written at the end of the Phase 3 session (28 November 2026) so a new session starts
  from what is true instead of re-deriving it. The *design* is not here — that is
  `docs/in-app-component-authoring.md` (the flow) and `docs/esp-idf-architecture.md` (the machinery).
  Every claim below was checked against the tree at the four commits named, and the commands are the
  ones actually run.
-->

Phase 3 is landed and unpushed: a component's record can be written, backfilled and audited through
the library's own store, and a person can re-state it from the pane without a model turn.

## The four commits

`main` is 42 commits ahead of `origin/main`; the four this document records sit directly below it,
and the tree is clean.

| Commit | Subject | Scope |
|---|---|---|
| `b6934e4` | Six doors open on a component's record, and they open on the library's own store | 24 files, +4393/−701 |
| `50ae2fd` | The contract card re-states a component's record from the pane, with no model turn | 10 files, +1013/−20 |
| `e611f60` | The documents say where a record is written, and what the card re-states | 2 files, +246/−18 |
| `db23bc0` | The build's last warning was an import nothing used | 1 file, −2 |

## What each piece is now

**The six doors.** `idf_add_component`, `idf_component_spec`, `idf_component_edit`,
`idf_component_audit`, `idf_component_repair` and `idf_component_backfill` all resolve their root
through `component_graph_for`, and both spellings are the coordinator's own — the dashed name a
transcript carries (`idf-component/spec`) and the tool name a model calls. Before this, a write
answered `GraphDb not initialized` whenever the library was not the open project, because the path a
call resolved and the path a read passed were one directory spelled two ways.

**The audit** is one check with two callers (`component_provenance.rs`): the shipped-spec walk that
`cargo test` runs over every committed copy, and `idf_component_audit` / `idf_component_repair`
against what an installation holds. Its five rules — the manifest is authoritative on the kind, a
device belongs to a driver and needs a part *and* a bus, a `device-facts` fact must be this part's
own shipped document, a driver must record one, and no second corpus may ride beside it. `toolkit`,
`ramen` and `actors` (`FRAMEWORK_COMPONENTS`) are named `shipped` and carry no spec: the framework
is not this library's record, so a spec beside one is a leftover the audit reports. A kept fill drops
the facts it cannot follow (`drop_unfollowable_facts`) before recording its own decision, because the
fill is the write that can correct the record it read where the audit can only report it.

**The rows and the backfill.** `component_rows` is the retrospective table that
`idf_component_backfill` shares with `examples/backfill_component_specs.rs`: a component predating
the graph is given the spec its own tree implies, written into the graph and beside it; a copy beside
a component is never overwritten; a row that disagrees with the manifest is refused and writes
nothing; a component the table does not describe is left to the tree.

**The write door's reply.** `idf-component/spec` answers `component`, `root`, `source`, `changed`
and `spec`. Two details that mislead on a first read: `changed` means *keys were stated*, not *values
differed*, so it is true whenever the caller sends prose, invariants or roles; and the device is one
statement — a part with no bus names no device, and an empty `part` clears it.

**The card.** `ComponentContractEditor` seeds every field from the record, posts
`idf-component/spec` through `SpireBridge.reviseComponentSpec`, and re-reads the answer so the card,
the findings above it and the status line move together. It sends what it shows rather than a diff,
which is why its status line says *Recorded* and not *Revised*. The bus picker offers the named buses
plus the record's own word, because the core accepts any non-empty bus: without that segment
`sd_card`'s `sdmmc` rendered no selection and a click could have rewritten it. A refused revision
still bumps `componentStatusTick`, since the attempt may have backfilled the record it read.

**One consequence worth knowing.** The card posts to the open project's root, because
`ComponentDetailView` is built from the component selected in that project. To revise a component in
the vendored library, open the library as the project — the door follows the pane, not the component.

## What was verified, and how

```sh
PATH=/opt/homebrew/bin:$PATH cargo test -p spire-esp32            # 925 passed, 0 failed
PATH=/opt/homebrew/bin:$PATH cargo fmt --all -- --check           # clean
PATH=/opt/homebrew/bin:$PATH cargo clippy -p spire-esp32 --all-targets
cd ui/swift && swift build && swift test                          # 146 tests in 9 suites
```

925 is 28 test targets plus the doctests — 29 `test result: ok` lines. The build prints no warning
(`012a055` removed the last one). Clippy's remaining findings all pre-date this work: none sits in a
line these commits wrote, which is worth re-checking by diff hunk rather than by line number, since
`coordinator.rs` grew by 688 lines and `build_manager.rs` shrank by 272.

Four environment facts that cost time this session:

- `cargo` is at `/opt/homebrew/bin` and is not on the non-login shell's PATH. An absolute `cargo`
  still fails subcommands, because the *lookup* goes through PATH: `no such command: clippy` is a
  PATH problem, not a missing install. Prefix `PATH=/opt/homebrew/bin:$PATH`.
- A shell command here dies at 30 s, so a suite is started detached (`nohup … &`) and polled.
- SwiftPM writes carriage-return line endings; pipe through `tr '\r' '\n'` before grepping its log.
- `Test Suite 'All tests' … Executed 0 tests` is XCTest's empty legacy suite. The real count is the
  `swift-testing` line: `Test run with 146 tests in 9 suites passed`.

## What is open

1. **The card has never been seen running.** Every test above drives a scripted backend; no UI or
   live run has exercised it. The five-minute check: open a project, select `sd_card`, press **Edit
   contract**, and confirm four bus segments with `sdmmc` selected, that a save reads
   `Recorded … (filled)`, and that an emptied prose box is refused or recorded as the core decides.
2. **The add's seed was left where it lands** (routing it through the coordinator is the one thing
   deliberately not done). It costs a backfill in the rare case where the add resolves against a
   different graph, never the prose: the same call renders the spec beside the component, which is
   what the next read reprojects. Revisit only if a symptom appears.
3. **`,vscode/` was deleted** — an untracked near-duplicate of `.vscode/settings.json`. If it returns,
   it is a stray, not a setting.

## Where to look

| Path | What it holds |
|---|---|
| `crates/spire-esp32/src/subsystems/project/component_persist.rs` | the `idf-component/spec` write door, its reply, the rendered YAML |
| `crates/spire-esp32/src/subsystems/project/component_provenance.rs` | the five rules, both callers, framework handling |
| `crates/spire-esp32/src/subsystems/project/component_rows.rs` | the retrospective table the backfill reads |
| `crates/spire-esp32/src/subsystems/project/component_status.rs` | the read: `has_contract`, rows from the stored spec and decision |
| `crates/spire-esp32/src/actors/coordinator.rs` | `component_graph_for`, both spellings, the audit stage's guidance |
| `crates/spire-esp32/src/actors/platform_tools.rs` | the six tools; the add's seed, bus lowercased |
| `ui/swift/Sources/SpireUI/Views/ComponentContractEditor.swift` | the card |
| `ui/swift/Sources/SpireUI/Views/ComponentDetailView.swift` | where the card sits, and `Implied` for an empty contract |
| `ui/swift/Sources/SpireUI/Bridge/SpireBridge.swift` | `reviseComponentSpec`, the tick, the re-read |

Tests by name: `component_provenance_tool_tests` (11), `component_backfill_tool_tests` (6),
`component_spec_tests` (2), `ComponentSpecRevisionTests` (5).

## Four mistakes this session made, so the next one does not

- **The three framework specs were restored** on the theory that their staged deletion was
  accidental. `the_shipped_library_audits_clean` proved otherwise: a spec beside a framework
  component is a finding, and the deletion was the work. The test caught it only because the whole
  suite was re-run after committing, which is the argument for doing that.
- **`changed` was read as "something differs"** when it means "keys were stated". The card's
  "unchanged" branch is therefore unreachable from the card, which is why its wording is *Recorded*.
- **A grep for `^#[test]` reported 0 tests** in `component_backfill_tool_tests.rs`; it uses
  `#[tokio::test]`. The file was never empty.
- **Clippy's `exit=127` was read as "not installed"**; it was PATH, twice.
