# Provenance

`spire-esp32` is a **fork**, not a rewrite: it was created by copying the
ESP32/ESP-IDF subset of `spire-code` (and, in Phase 2, the `spire-idf`
component library) into a new repository so the ESP32 pipeline can evolve
without carrying the polyglot build layer.

The two source repositories are left untouched and remain the reference
implementations.

## Source state at copy time

| Repo | HEAD | Working tree |
| --- | --- | --- |
| `../spire-code` | `ef2ae64` | 37 modified/untracked paths (the copy includes this working-tree state) |
| `../spire-idf` | `39c1616` | 2 modified/untracked paths (to be folded in during Phase 2) |

Copied on 2026-10-18.

Because the copy was taken from the working tree, the device-facts work
(`ft6336.md`, `gt911.md`, `cores3.md`, their `FACTS_DOCS` registration and the
retrieval-manifest gates) is included even though it was not committed in
`spire-code`.

## What was copied

- `crates/spire-esp32/` — the whole crate (src, tests, examples, resources,
  `templates/esp-idf`, `templates/container`) as the starting point. The
  non-ESP32 modules are being removed in place; see the trim log below.
- `ui/swift/` — SwiftUI sources and `Package.swift` (no `.build/`).
- `docs/`, `schema/`, `tools/`, `build/`, `Makefile`, `Cargo.lock`,
  `.gitignore`.

Not copied: `target/`, `ui/swift/.build/`, `.spire/`, the original Git
history, and `spire-code`'s root `templates/` (the Rust `spire-app` scaffold,
which has no ESP32 counterpart).

## Renames

| Before | After |
| --- | --- |
| package `spire-code` | package `spire-esp32` |
| lib crate `spire_code` | lib crate `spire_esp32` |
| binary `spire-core` | binary `spire-esp32` |
| `libspire_code.dylib` | `libspire_esp32.dylib` |

The C ABI symbol names (`spire_send_json`, `spire_wait_for_event`, …) are
unchanged, so the Swift bridge only needed the dylib filename updated.

## Trim log

Phase 1 keeps the crate compiling under its new name first; the non-ESP32
build modules are then deleted with the compiler as the guide.

Removed in Phase 1 (with every registration and test that enumerated them):

| Removed | Reason |
| --- | --- |
| `build/cargo.rs`, `node.rs`, `swift.rs`, `python.rs`, `go.rs`, `maven.rs`, `gradle.rs`, `make.rs`, `ruby.rs`, `meson.rs` | language/build modules outside the ESP32/C++ domain |
| `build/hal_migration.rs`, `hal_rust_contract.rs` | the Rust-on-ESP32 HAL path (locked decision: C++ only) |
| `build/spire_app_scaffold.rs` | Rust `spire-app` workspace scaffolder |
| `templates/container/` | Rust actor/executor container template |
| `examples/spire_app_e2e.rs` | Rust app end-to-end example |
| `tests/build_config_routing_tests.rs` | Cargo + Make + SwiftPM multi-config routing |
| `tests/system_flow_tests.rs` | every fixture shells out to `meson setup`; Phase 4 rebuilds these flows on the ESP-IDF/CMake fixtures |
| `parse_source_file_routes_to_cargo_module` | Rust tree-sitter parse path |

Changed in the same pass:

- `cpp_compile_gate` now drives the host C++ build with **CMake**
  (`cmake -S . -B build-<platform>`, `cmake --build build-<platform>`) instead
  of Meson, including its "not configured" setup message and the test that
  pins it.
- `analyze_routes_to_cargo_module` → `analyze_routes_to_cmake_module`.
- FFI/standalone bootstrap register **cmake** as the config-file module and
  **esp-idf** as the platform module; the module-operation capability test
  pins both.
- `build_default_registry`/tool tests no longer enumerate the dropped modules.

Still to trim (Phase 3): the generic `ProjectStructure` branches in
`project_creation.rs`, capability vocabulary entries, and the Swift UI's
language/target pickers.

## Phase 1 acceptance

Run in the new tree on 2026-10-18:

| Gate | Result |
| --- | --- |
| `cargo check --workspace --all-targets` | pass |
| `cargo fmt -p spire-esp32 --check` | pass |
| `cargo test -p spire-esp32` | pass (exit 0; 0 failures) |

Suites that ran: 483 lib tests, 62 actor tests, 1 build-tool registration,
1 capability profile, 4 IDF component-edit, 4 IDF project-routing,
16 black-box integration (the real `spire-esp32` binary over TCP),
4 modify-code LLM, 11 plan-orchestrator, 6 RAG manifests, 1 RAG fill,
28 tool-orchestrator.

## Phase 2 — the component library, folded in

`../spire-idf@39c1616` (working tree, including its 2 uncommitted paths) is now
`idf/` at the repository root: `CMakeLists.txt`, `sdkconfig.defaults`, `main/`
(the build harness), `components/` (the framework, drivers and `lvgl_display`),
`tools/`, `SPIRE.md`, `API.md`, `README.md`.

Copied without `.git`, `.spire/`, `build/`, `sdkconfig`, and the per-component
`test/build/` directories. LVGL (`components/lvgl/upstream`, a **submodule** in
the source repo) is now **vendored in place**: its files are committed,
`.gitmodules` is removed, and `tools/vendor-lvgl.sh --status` reports the
vendored version (`9.6.0`) instead of moving a gitlink.

Coupling re-pointed:

- `CreateProjectSheet.defaultLibrary` now points at
  `~/naturesense/spire/spire-esp32/idf` *(Phase 7d: through `SpireCorePaths.libraryRoot`,
  which asks the core — see below)*.
- `resources/rag-ingest/spire-idf.ingest.yaml` is a `local` source
  (`path: docs`) instead of `github_repo`; nothing is fetched at install time.
  *(Phase 7d: `path` is the token `__SPIRE_LIBRARY_ROOT__`, replaced with the live
  `idf/` root as the manifest is installed.)*
- `rag_bundle::IDF_DOCS` lists the documents shipped into
  `<store>/spire-idf/docs/` (`SPIRE.md`, `README.md`, `API.md`,
  `components/lvgl/README.md`), and `install_into` writes them.
  *(Phase 7d: `IDF_DOCS` is gone; the corpus globs the live tree instead of
  shipping copies.)*
- The manifest now claims `**/API.md`. The new
  `the_spire_idf_corpus_ships_the_library_documents_it_installs` gate caught
  that `API.md` was shipped but unclaimed — a corpus silently missing the
  function reference. *(Phase 7d: replaced by
  `the_spire_idf_corpus_is_generated_from_the_embedded_library`, which pins the
  resolved path and the include/exclude globs against the real tree.)*

Acceptance:

| Gate | Result |
| --- | --- |
| `idf.py set-target esp32s3 build` (in `idf/`) | exit 0; `idf/build/spire-idf.bin` produced |
| host `ctest` in every `components/*/test` | 12/12 suites pass |
| `cargo test -p spire-esp32 --test rag_bundle_manifests` | 7/7 |

## Phase 3 — de-specialize

Done so far:

- The **New project** catalogue (`ui/swift/.../Models/ProjectType.swift`) is the
  ESP32 pair only: *ESP32 Components* (`idf_library`) and *ESP32 Application*
  (`idf_application`). The Rust+SwiftUI row and both Linux SBC stubs are gone,
  and the Swift gates in `SpireUITests.swift` now pin the two rows.
- `schema/capabilities.yaml` and `src/capability_vocabulary.rs` were inspected:
  they are **hardware** vocabulary (radio, bus, pins, roles), not language
  vocabulary. There is nothing language-specific to remove there.
- The binary rename (`spire-core` → `spire-esp32`), the Swift dylib name, and the
  standalone bootstrap (cmake + esp-idf modules only) landed in Phase 1.

## Phase 3b — the Rust-on-ESP32 structure removed

The fork keeps only the C++/ESP-IDF half, so the structure that existed for the Rust
path was removed rather than left disabled:

| Area | What went |
| --- | --- |
| RAG corpora | `esp-rs-book`, `esp-idf-hal` and `rust` removed from `BUNDLE` (`src/actors/rag_bundle.rs`) and their manifests deleted. Remaining corpora are C/C++: `esp-idf`, `esp-idf-lib`, `esp-bsp`, `m5unified`, `waveshare`, `lvgl`, `esp-dl`, the Spire corpora and `device-facts`. |
| AST parsing | `src/build/ast_parser.rs` — the generic Rust/JavaScript/Python tree-sitter walker — deleted. It had no callers left: the C++ path is `generic_helpers::cpp_parser`, which uses `tree-sitter-cpp` directly. `tree-sitter-rust`, `tree-sitter-javascript` and `tree-sitter-python` dropped. AST *storage* (`AstParseResult`, `AstNodeData`, `AstEdgeData`, the regex parser) is unchanged. |
| Platform model | `Platform.rust`/`PlatformRust`, `Platform.hal`/`PlatformHal`, `cargo_config()`, `meson_cross_file()`, `CrossSpec`, and the graph keys `rust_target`/`rust_idf_target`/`rust_flash`/`hal_crate`/`hal_version`/`hal_features` removed from `src/platform.rs` and `src/actors/platform_codec.rs`. `hal_add_platform` no longer writes a Meson cross file. |
| Swift mirror | `Models/Platform.swift`'s `rust`/`hal` fields and both structs; `ConfigurationViewerView`'s HAL and Rust-toolchain cards; `ActorAssignment.boardJSON` no longer writes `hal`. |
| Swift UI | `ProjectAnalysisView`'s HAL/Meson mode (`isHalProject`, `isSpireAppProject`, the platform tree, the add-platform sheet) and `Models/ProjectLayout.swift`; `SyntaxHighlighter` is C/C++ only. |

`ApplicationSpec.board.hal` is deliberately **kept**: it names the board
*abstraction* (`m5unified`), which is a C++ library, not a Rust crate.

Remaining after Phase 7 was the legacy HAL wizard — one feature, whose Rust
tools (`hal_add_target`, `hal_add_platform`, `hal_fill_*`, the HAL viewer
endpoints) and Swift screens called each other, so it belonged to a pass that
retired it whole. **Phase 7b is that pass** (see below): the 22 `hal_*` tools,
`modify_contract`, and every Swift HAL screen are gone, while `board.hal` and the
`spire-core` `ProjectStructure::Hal` vocabulary stay.

## Phase 4 — acceptance ladder

| Gate | Result |
| --- | --- |
| `cargo test -p spire-esp32 --lib` | 483 passed (7 ignored), exit 0 |
| `cargo test -p spire-esp32 --test rag_bundle_manifests` | 7/7 |
| `idf_project_routing_tests` / `idf_component_edit_tests` | 4 + 4 pass |
| host `ctest` in all 12 `components/*/test` suites | 12/12 |
| `SPIRE_FILL_CORPUS=device-facts … rag_fill_tests -- --ignored` | 6 docs ingested into the store |
| `a_device_facts_query_answers_with_that_part_and_not_its_neighbour` | pass; `cores3` 0.1338 vs `ft6336` 0.1124 — the margins measured before the fork are unchanged |
| scaffold of `PM25_METER` (minus the BSP, see below) → `idf.py set-target esp32s3 build` | exit 0; `build/pm25-meter.bin` produced |

### Two findings from the end-to-end scaffold

1. **The canonical example named a library component that does not exist.**
   `examples::PM25_METER` (and `docs/example-composition.spire`,
   `docs/composition-format.md`) said `moving_average`; the library's component
   is `rolling_average` (`RollingAverage`). A scaffold of the example therefore
   emitted `REQUIRES … moving_average` and CMake refused the build with
   `Failed to resolve component 'moving_average' required by component
   'air_quality'`. The example and the assertions derived from it now say
   `rolling_average`. Synthetic tests that use `moving_average` as an arbitrary
   component name are unchanged, as is the deliberate "design claims a library
   component the library does not have" mismatch test.

2. **A board BSP is resolved by the ESP-IDF component manager at build time.**
   The example's board names `bsp: m5stack_core_s3`, so the scaffold writes
   `main/idf_component.yml` with `m5stack_core_s3: "*"`. On this machine the
   manager reported `no versions of espressif/m5stack_core_s3 match *` even
   though the registry serves the component — a component-manager/registry
   resolution problem, not the scaffold (the dependency is correct and the
   component exists). The end-to-end build was therefore run with the same
   design **minus the BSP** (`board: { chip: esp32s3 }`), which exercises the
   whole scaffold → CMake → compile path without a managed dependency.

   Phase 6 pins the dependency (`BSP_VERSIONS`), and the pin **resolves**:
   `idf.py set-target esp32s3` fetches `espressif/m5stack_core_s3 (4.1.0)` and
   its 18 transitive dependencies. Configuration then stops on a *different*
   issue: the library's vendored LVGL (an `EXTRA_COMPONENT_DIRS` component)
   overrides the managed `lvgl/lvgl`, so the BSP's optional decoder components
   (`freetype`, `libjpeg-turbo`, `libpng`, `lz4`) ask about `LV_USE_*` options
   whose Kconfig is no longer in the build, and the component manager reports
   `Missing required kconfig option after retry`. The BSP-less build below
   remains the end-to-end proof; reconciling the vendored LVGL with a BSP that
   pulls the managed one is the next step, not a scaffold defect.

## Phase 5 — tidy

- `README.md` describes the merged tree and its build/test entry points.
- `docs/*.md` now resolve under `crates/spire-esp32/`; the `rag_bundle`
  `file:line` anchors were re-pointed after `IDF_DOCS` (since retired in Phase 7d)
  moved `install_into`, and the "only corpus with shipped documents" claim then
  covered both `device-facts` and `spire-idf`.
- `.gitignore` covers the vendored library's build output, `sdkconfig` and the
  per-component host-test `build/` directories.
- Fresh history: four commits from the initial import to the Phase 4 gates;
  this file is the provenance record.

## Phase 6 — de-Rusting, the BSP pin, and IDF/CMake system flow

| Gate | Result |
| --- | --- |
| `cargo fmt --check` | clean |
| `cargo test --workspace` | 628 passed, 0 failed, 12 ignored (16 test binaries) |
| `swift test` (`ui/swift`) | 59/59 |
| host `ctest` in all 12 `idf/components/*/test` suites | 12/12 |
| `cargo test -p spire-esp32 --test system_flow_tests` | 9 passed, 1 ignored (live model) |
| BSP-less `PM25_METER` scaffold → `idf.py set-target esp32s3 build` | exit 0; `build/pm25-meter.bin` (190,416 bytes) |
| `PM25_METER` scaffold with the BSP → `idf.py set-target esp32s3` | pin resolves (`espressif/m5stack_core_s3 (4.1.0)` + 18 deps); configure stops on the vendored-LVGL/managed-LVGL conflict (Phase 4, finding 2) |
| device-facts margin (`cores3` vs `ft6336`) | 0.1338 vs 0.1124 — unchanged (re-measured) |

The system-flow suite (`tests/system_flow_tests.rs`) was ported from the
pre-fork tree. Its fixture is **CMake/Ninja** rather than Meson, and it covers
the tool registry, a real build-manager refusal, `modify_code` apply and
rollback against a real compiler, a declared device reaching the application
(and writing no phantom component for a board part), and the
`platforms/config` device facts. Phase 7b removed its `modify_contract` case
with the tool. The live `createProject → fill → build` run stays `#[ignore]`d
and reads its library from `SPIRE_LIVE_LIBRARY`, so it can point at the
vendored `idf/`.

The fixture uses **Ninja** deliberately: a flow writes a rewrite and rebuilds
in the same second, and Make's second-granularity timestamps then treat the
object as current — a deliberately broken file would look like a passing build.

The two Fix & Verify system tests are in the port as of Phase 7 (see below). The
deterministic one found a real defect in the stale-diagnostic sweep before it
could pass — which is the reason the coverage belonged with the artifact fix.

### The BSP pin

`main/idf_component.yml` now writes `m5stack_core_s3: "4.1.0"` instead of
`"*"` (`BSP_VERSIONS` in `src/build/idf_projects.rs`). A `published` component
and a BSP with no table entry still get `"*"`, so a newly added board still
scaffolds. The registry resolution is proven by the dependency list in Phase 4
finding 2; the configure failure there is the LVGL conflict, not the version.


## Phase 7 — the vendored-LVGL/BSP reconciliation, and the Meson-era sweep

| Gate | Result |
| --- | --- |
| `cargo fmt --check` | clean |
| `cargo check -p spire-esp32 --all-targets` | clean |
| `cargo test -p spire-esp32 --lib` | 483 passed, 0 failed, 7 ignored |
| `cargo test -p spire-esp32 --test system_flow_tests` | 10 passed, 0 failed, 2 ignored (live model) |
| `cargo test --workspace` | 632 passed, 0 failed, 13 ignored; exit 0 |
| `swift test` (`ui/swift`) | 59/59 |
| host `ctest` in all 12 `idf/components/*/test` suites | 12/12 |
| BSP-less `PM25_METER` → `idf.py set-target esp32s3 build` | not re-run here (no ESP-IDF on this machine); this phase does not touch that path |
| `PM25_METER` with the BSP → `idf.py set-target esp32s3` | not run here (no ESP-IDF on this machine); the change is configure-time and needs a real BSP build to prove |

### The LVGL conflict: the symbols a BSP tests for, not LVGL's whole menu

The Phase 4 finding was exact. The vendoring wrapper registers a component named
`lvgl` with **no Kconfig**, so the BSP's optional decoder components
(`freetype`, `libjpeg-turbo`, `libpng`, `lz4`) have rules on `CONFIG_LV_USE_*`
symbols that no loaded Kconfig defines, and the component manager stops with
`Missing required kconfig option after retry`.

`components/lvgl/Kconfig` now defines those symbols — the nine external
decoders LVGL itself knows (`LZ4`, `LIBPNG`, `LIBJPEG_TURBO`, `FREETYPE`,
`FFMPEG`, `LIBWEBP`, `RLOTTIE`, `THORVG`, `TINY_TTF`), all `n`, plus the two
`_INTERNAL` toggles (`LV_USE_LZ4_INTERNAL`, `LV_USE_THORVG_INTERNAL`) that
default `y`, exactly as upstream's do. It is
**deliberately not** `upstream/Kconfig`: that is a generated ~3,500-line menu,
and `upstream/` is a submodule that may not be checked out, so a Kconfig that
sourced it would fail the configure step on a clone that never ran
`tools/vendor-lvgl.sh` — the one outcome the wrapper exists to prevent. The
names, types and defaults mirror upstream, so a rule written against the
managed component resolves against this one.

`lv_conf.h` remains the authority for what is compiled. The Kconfig answers the
component manager; the header answers the compiler. The wrapper's `README.md`
and `SPIRE.md` state that division, and the `CMakeLists.txt` comments no longer
claim the wrapper has no Kconfig.

### The Meson-era sweep

- **Fix & Verify's artifact** is now discovered, not guessed:
  `autofix::built_artifact` reads the build directory a run used (`build/`, or
  `build-<platform>`) and returns the newest top-level `.bin` (falling back to
  `.elf`) — ESP-IDF's `<project>.bin`. A nested image (the bootloader) is never
  named, and a host CMake executable (no extension) is deliberately not named.
  The old code built `build-<platform>/<target>`, a path no CMake or IDF build
  writes.
- **The two unported system tests are ported** onto the CMake/Ninja fixture:
  `fix_and_verify_fixes_a_real_defect` and the `#[ignore]`d live-model
  `a_real_model_fixes_a_real_defect`.
- **The port found a real defect.** The stale-diagnostic sweep compared an
  absolute compiler path with the project root by string prefix. On macOS the
  compiler reports `/private/var/...` while the caller holds `/var/...`, so the
  old errors were never superseded: the rebuild succeeded, the graph still said
  three errors, and the loop reverted a correct fix as "3 → 3". The comparison
  now canonicalises both paths (and falls back to a boundary-aware lexical
  check), which also stops a sibling `/p/app-2` being mistaken for `/p/app`.
- `Platform::is_embedded` is ESP-IDF only; the retired `esp-hal`/`rp2040`
  spellings no longer offer a project type nothing builds.
- The plan prompt, the `ffi.rs` config default and project-root marker list, and
  the autofix comments no longer name Meson.

### The legacy HAL wizard retired (Phase 7b)

The HAL wizard was the last cross-language feature left over from the pre-fork
tree. It was removed whole rather than disabled, because its Swift half had
already lost its entry point — `SpireBridge.selectedDomain` was never assigned a
non-nil value, so `halCard`, `verifyHAL()`, `MigrateHalCard` and both HAL
portals were unreachable — while the Rust half still advertised tools that
either had no handler (`hal_sanity_check`, `hal_migrate_*`) or answered a caller
that no longer existed.

| Area | What went |
| --- | --- |
| Build tool surface | `hal_tool_definitions()` and its 22 `hal_*` definitions; `modify_contract`; the HAL arms of `call_tool`; `hal_generate_plan`/`_apply`, `verify_written_placeholders`, `cpp_compile_gate`, `cpp_gate_status`, `HalImplContext`, `hal_impl_generation_context`, `hal_llm_generate_source`, `CppStubArtifact`. The ESP-IDF definitions that shared the block (`idf_add_component`, `idf_remove_component`, `cpp_syntax_check`) moved to `component_tool_definitions()`. |
| Build helpers | `actors/hal_fill.rs`, `build/modify_contract.rs`, and the HAL half of `build/generic_helpers.rs` (contract parsing, placeholder generation, coverage, doc graph/lint, state/report/verify, prompts, meson wiring). `spire_framework_hints`, `cpp_syntax_check`, `compile_fix_prompt`, `strip_code_fences` and the parse/repair helpers stay. `verify_spine` went with its only consumer. |
| Project creation | `CreationStepType::WriteHalContract` / `WriteHalImplementation` and their executor, parser and description branches. |
| Coordinator | `propose_hal_fix` (`hal/fixPropose`), `handle_modify_contract` + `CoordinatorContractModify` (`modify-contract` and `tools/call` `modify_contract`). |
| AST | `AstParseResult.docs` (the `HalDoc` vector) — nothing else read it. |
| Swift | `HalDocReport.swift`, `HalGeneration.swift`, `HalMigrationPlan.swift`, `ModifyContractReport.swift`, `HALViewerPortal.swift`, `HALVerificationPortal.swift`; the HAL properties/refresh/methods on `SpireBridge`; the HAL card, fill/generate flows and contract gate in `MainView`; `HALLintStatusView`, `HALFixVerifyPanel`, `MigrateHalCard` and `FixWindows` in `ContextActionPane`; `HalFillItem`/`HalMethodSig`. `HalFixProposeResult` became `FixProposeResult` in `Models/FixProposeResult.swift`, because the ordinary `build/fixPropose` compile-fix loop still uses it. The orphaned wrappers went too: `SpireBridge.cppSyntaxCheck` and its `CppSyntaxReport`/`CppSyntaxError` types (only the deleted verification portal called them), and `MainView.findTreeDir`/`treeHasFile` (only the deleted HAL domain tree used them). |

Kept deliberately: `board.hal` (`m5unified`/`bsp`) in `ApplicationSpec`, the
`spire-core` `ProjectStructure::Hal` / `ProjectDomain` vocabulary (shared with
`spire-code`), the `esp-hal` fixtures and RAG corpus names (device facts), and
the `cpp_syntax_check` tool (a structural C++ check with no HAL involvement; it
stays on the Rust side, where `idf_add_component` also lives).

### Dead Swift UI removed after the HAL wizard (cleanup pass)

With the HAL entry points gone, a symbol sweep over the Swift package found a
second layer of code with no callers. None of it was HAL code — it was
pre-existing fork/upstream leftover — and it was removed with the compiler as
the guide:

| Area | What went |
| --- | --- |
| Layout | `MainView.middlePane` and the members only it used (`contextTitle`, `contextSubtitle`, `leftWidth`, `isDraggingBottom`, `dragHorizontal`, `dragGesture`); the unreachable `TargetScopedPanel` (~225 lines) and `Views/SubprojectDetailCard.swift` (489 lines, including `BuildDetailView`). The live body (analysis / source tree / dependencies) is unchanged. |
| Bridge old flows | `makeLLMService` and `Services/LLMService.swift` (settings go through `fetchLlmConfig`/`saveLlmConfig`); `planScaffold` and `PlanScaffoldResult`; `appendBuildEvent`, `startBuildEventConsumer`, `stopBuildEventConsumer` and `buildEventDrainTask` (the live consumer is `BuildService`'s); `deviceRun`, `generateAppSpec`, `scaffoldProjectLegacy` and its only helper `writeFile`, `fetchTools` and `mcpTools`/`mcpToolsLoading`, `specDesignState`, `fetchDependencyDocs`, and `AppSpecSummary` (`Models/AppSpec.swift`). |
| Smaller orphans | `ProjectTree.buildProjectTree`/`buildNodes`/`insertSubproject`/`ProjectTreeNode` (the file keeps `badgeLabel`/`badgeColor`), `ContextActionPane.actionCard`, `ToolsOverviewView.coreServer`, `BuildService.dependencyDocs`, and the unused `str`/`err` bindings left by commented-out debug prints in `SpireBridge.readFile`/`ProjectService.readFile`. |

Gates after the cleanup pass: `swift build` complete with no warnings from the
removed surface (the remaining Swift warnings are pre-existing and unrelated),
and `swift test` 58/58.

Gates at Phase 7b:

| Gate | Result |
| --- | --- |
| `cargo check -p spire-esp32 --all-targets` | clean (no warnings from the removed surface) |
| `cargo test -p spire-esp32 --lib` | 431 passed, 7 ignored |
| `cargo test -p spire-esp32 --test actor_tests` | 62 passed, 1 ignored — includes `test_build_registry_drops_hal_tools_and_keeps_idf_tools` |
| `cargo test -p spire-esp32 --test system_flow_tests` | 8 passed, 2 ignored (the removed `modify_contract` case is gone) |
| `cargo test -p spire-esp32` (all targets) | exit 0 |
| `swift build --package-path ui/swift` | Build complete |
| `swift test --package-path ui/swift` | 58/58 (the removed `ModifyContractReport` decode test accounts for the one-test delta) |

### The non-ESP32 RAG corpora removed (Phase 7c)

The bundle still carried two generic Spire corpora — `spire-core` (the core library's
architecture, RAG and spatial docs) and `spire-actor` (the actor-model library's docs).
Neither describes anything specific to ESP32, and this application's knowledge store is
meant to hold only ESP32 knowledge, so both were removed from `BUNDLE`, their manifests
deleted from `resources/rag-ingest/`, and the already-installed `knowledge/spire-core`
and `knowledge/spire-actor` directories removed. The `spire-idf` corpus stays: it is the
component library an ESP-IDF application is built on.

The comments in `esp-idf-lib.ingest.yaml`, `esp-dl.ingest.yaml` and `spire-idf.ingest.yaml`
that pointed at the deleted `spire-core` manifest for the `**/`-prefix rule now state the
rule directly, and the Swift install hint and the architecture doc name only `spire-idf`.

Gates at Phase 7c:

| Gate | Result |
| --- | --- |
| `cargo test -p spire-esp32` (all targets) | 16 suites, 578 passed, 0 failed, 13 ignored |
| `cargo test -p spire-esp32 --test rag_bundle_manifests` | 7 passed |
| `swift build --package-path ui/swift` | Build complete |
| `./build/assemble-app.sh` | `build/Spire.app` rebuilt |
| `install_rag_bundles` | 9 corpora installed; no `spire-core`/`spire-actor` in `~/.spire/spire-esp32/knowledge` |

### The component library as a first-class project, and a live `spire-idf` corpus (Phase 7d)

The embedded `idf/` tree was a library an application was built against, but not a project the app
could open: its components were reachable only through a dependent. It is now the first-class
**Component Library** — a `shippingbox` icon in the icon bar that calls `project/open` on it, the same
route an application opens by, so its components become subprojects and its build/test/lint/modify
flows are available without scaffolding anything. A missing tree is reported in an alert rather than
silently creating an empty directory (`project/open` creates what it is given).

The path is resolved once, in `library::library_root()`: `$SPIRE_LIBRARY_ROOT` when set, else
`<repo>/idf/` anchored on `CARGO_MANIFEST_DIR` (not a hard-coded home directory), canonicalised when it
exists. Three surfaces consume it, and they can no longer disagree:

- the host's icon, through the new FFI entry point `spire_library_root()` and
  `SpireCorePaths.libraryRoot`;
- `CreateProjectSheet.defaultLibrary`, which now asks the core instead of spelling
  `~/naturesense/...`;
- `rag_bundle::install_into`, which writes the `spire-idf` manifest with the resolved root substituted
  for `__SPIRE_LIBRARY_ROOT__`.

The `spire-idf` corpus no longer ships four copied documents. It globs the live tree
(`**/SPIRE.md`, `**/README.md`, `**/API.md`) and excludes the vendored LVGL checkout, build output, the
build harness, host tooling and component tests. `IDF_DOCS` is gone; a document added to a component is
in the next ingest with no list to update. The installer also removes the superseded
`<store>/spire-idf/docs/` copy, so a store filled by an older binary converges on re-install. The corpus
still tracks the tree at **ingest** time, not at every save — automatic re-embedding on file change
remains a deliberate, separate step.

Gates at Phase 7d:

| Gate | Result |
| --- | --- |
| `cargo check -p spire-esp32 --all-targets` | clean |
| `cargo test -p spire-esp32 --lib` | 431 passed, 7 ignored |
| `cargo test -p spire-esp32 --test rag_bundle_manifests` | 8 passed |
| `swift build --package-path ui/swift` | Build complete |
| `swift test --package-path ui/swift` | 58/58 |
| `cargo run -p spire-esp32 --example install_rag_bundles` | 9 corpora installed; `spire-idf/ingest.yaml` names `/Users/steve/naturesense/spire/spire-esp32/idf`, and the legacy `spire-idf/docs/` is gone |
| `nm -gU target/release/libspire_esp32.dylib` | exports `_spire_library_root` |

### A component's contract in the graph, and a test that can fail (Phase 8)

The edit flow had a gap where the contract should be. `idf_component_edit` was given a component's
header, its `SPIRE.md` and one sentence of fill prose, and nothing stated what the component *promised*
— which capabilities it provides, what device it drives, or which document its protocol came from. Two
failures ran out of that gap, and neither is visible by reading the code that results:

- **A spec that cited a neighbour.** `device-facts` is keyed by part, but the retrieval ranked the whole
  corpus by description: a live batch answered `axp2101` with `bmi270.md` and `ili9342` with
  `gt911.md`, and both were recorded as the component's own protocol. A citation is the kind of value
  nothing downstream re-derives — every later edit stands on it.
- **A test that agreed with its code.** `sps30`'s first test had been written from the same reading of
  the protocol as the implementation, so the Sensirion CRC seed was wrong in both and every case
  passed. Reading the test again cannot find that; only something the source did not produce can.

**The spec.** `subsystems/project/component_spec.rs` decomposes a component into five typed nodes —
anchor (name, kind, fill prose, invariants), device (part, bus, address), roles (capability paths),
facts (corpus documents) and the design record — and is pure: `reconstruct(decompose(spec)) == spec` is
a test, not a convention. `ComponentSpec::validate` refuses what the rest of the system cannot honour: a
role the capability vocabulary does not know, a device on a library, a blank name/part/bus, a fact that
names no document, and a `device-facts` fact that is **not this part's own**. `merge_facts` unions by
corpus and document, so an edit can add a precedent without losing the protocol.

**The store.** `component_persist.rs` writes that decomposition the way an application's composition is
written — one `AttrNode` per node, `Custom(<predicate>)` edges, scoped `{library}::{component}` because a
component's name is only unique within its library — and a store **replaces**: children the spec no
longer states are pruned, so a removed role cannot come back as a stale `role.2`. The rendered
`SPIRE.component.yaml` sits on the anchor as a copy; the graph is what a flow reads. `decision.rs` now
holds the versioned decision both spec kinds share (source, version, fingerprint, freshness), and
`graph_io.rs` is the one codec for the property envelope and scoped names — `spec_persist`,
`composition_persist` and `edit_history` had three copies of it.

**The doors.** `project/componentSpec` answers a component from the graph, or from the tree when the graph
has never seen it (marked implied, and undecided — looking is not a leg that writes, so a read never
backfills). The first **edit** of a component that predates the graph backfills one from what its own
`CMakeLists.txt` states, recorded as a stub nobody has decided; an edit merges the facts it retrieved and
records the decision when the gate passes, so a spec is ratified by the run that kept it; and
`idf_add_component` validates the spec **before** it writes the skeleton, because refusing a contract
after the files exist is refusing too late.

**The list.** `component_status.rs` answers **every** component of a library in one read
(`project/componentStatus`) — the navigator's two dots per row: how much of the contract exists, and what
the newest `idf_component_edit` run's gate decided. It is composed of the doors above rather than a second
reading of them: membership is the analyzer's rule (a directory under `components/` with a
`CMakeLists.txt`, sorted), `filled` is a stored spec with `has_contract()`, freshness is the same
`freshness_json` in `decision.rs` both `project/verifyApplication` and this door write, and the gate is
the newest history record reduced to `{success, up_to_date, verified, chip_build, at}` — `null` when
nothing was ever written, which is not a failed run. The read **stores nothing**: a component nobody has
described comes back `implied` and stays that way, because a navigator drawing a list must not decide a
contract nobody asked for (a test asserts the anchor count is unchanged afterwards). A component whose
manifest states no kind is `no_kind` — an answer, not an error, so one silent component cannot hide the
rest of the list.

**The live read.** The dots do not wait for a manual reload. The file watcher already streams every
change under the project root, and the one Swift consumer bumps `componentStatusTick` on any path under
`components/` — a kept write, a refused one (it writes, then reverts, so the watcher sees both), an add,
a remove, or a hand edit — which re-runs the same read. The read stays a read: a live refresh re-reads
the graph and decides nothing, so watching the navigator cannot backfill a stub the way an edit would.
The *row list* is a different matter: it is the analyzer's, the watcher's in-place tree patch cannot add
or drop a row, so a **component directory** appearing or disappearing (or its `CMakeLists.txt`, the
analyzer's own membership rule) schedules a coalesced quiet re-analysis — `AnalyzeProject` without the
`.opening` transition, re-resolving the selection by path and clearing it only when the selected row is
gone. An ordinary edit inside a component is deliberately *not* a boundary: it moves dots, not rows, and
re-scanning for it would flash the pane for nothing.

**The retrieval.** The ranking is no longer trusted with the key: `component_device_lookups` asks for the
whole corpus, `promote_part_document` puts the document named for the part in front, and only a document
that passes `document_is_the_parts_own` is recorded as a fact. `store_component_spec` runs `validate` on
every record it writes — backfill, merge or hand edit — so the same rule holds at the store.

**The test as an oracle, not an echo.** Both edit requests now say where an expectation comes from. A
driver's expected frames are *transcribed* — command word, register, checksum byte, decoded value — from
the part's own protocol section or the user's words, never computed from the code being written, with the
self-check that changing the command word, CRC seed or framing must not leave the test green. A library's
expected values are worked out by hand from the definition the user gave, with the same check on a
constant, an index or a sign. And the host build is now `cmake --build --clean-first`: make compares
timestamps at whole-second resolution, so an edit applied in the same second as the baseline build was
being verified by the **previous** object file.

**The evidence.** Three suites, each able to fail:

- `component_mutation_tests` — copies a component to a temp tree, asserts the control (the unmutated copy
  builds and its test passes), then plants compiling bugs one at a time: a checksum seed, a command word,
  a decoded byte, a settling delay. A mutant that survives is a test and a source that still agree about
  something they both got from one place; a build failure counts as a survivor, not as a catch.
- `component_rollback_tests` — the real modify spine and the real gate against `sps30`, with a planted
  CRC seed that compiles and is caught by the test; asserts `files_reverted` **and** all three files
  byte-identical afterwards. `CodeDriver::revert` now reads its own restore back, because a batch run had
  reported a revert whose bytes were still on disk.
- `component_spec_tests` — every shipped `SPIRE.component.yaml` resolves to its own part: name matches its
  directory, kind agrees with the component's `CMakeLists.txt`, a device only on a driver, and each
  `device-facts` source is this part's own and shipped in `FACTS_DOCS`. A planted set (neighbour document,
  unshipped document, no document, library with a device, wrong kind, blank fact) proves the check refuses,
  beside an accepted control.

**What ships.** Retrospective specs for all thirteen components, including the three framework ones;
`device-facts` documents for `axp2101`, `bm8563`, `bmi270`, `ili9342` and `st7789`, which had none; and
two harnesses — `backfill_component_specs`, which writes the specs from what the tree already says, and
`regenerate_component`, which is the audit: an **empty** instruction, the app's own coordinator/RAG/LLM/gate,
ten components in one batch, a tar backup of `components/` on top of the per-run rollback, and a non-zero
exit iff any spec failed to carry its component.

**The pane.** A selected component now opens in the right pane (`ComponentDetailView`) instead of a sheet:
write, history and remove hang off one box that starts from the spec's own words, the navigator
(`ProjectNavigator`) is one tree rather than two overlapping ones, and a framework component offers none of
the three. `ComponentSpec.swift` decodes leniently — a pane that refuses to open is worse than one with a
gap — and requires only `spec`.

**The audit.** `regenerate_component -- all` is the phase's live gate: each of the ten editable
components goes through the app's own `idf_component_edit` with an **empty** instruction, so the only
thing asked for is the spec — description, invariants, facts, header, `SPIRE.md` — retrieved by the RAG
actor, written by the LLM actor, and kept only if the component's own host test passes. All ten passed,
twice. Because this is the edit door, each file is shown to the model as it rewrites it, so the audit
measures **agreement with the spec** rather than reconstruction from it: on the second batch five came
back **up to date** — every file read against its spec and returned unchanged — and four of the five
rewrites differed from the file they replaced by nothing but whitespace. The fifth, `st7789`, gained an
assertion that the panel's tuning parameters go out in order — transcribed from the datasheet, not read
back from the driver — which is exactly the oracle this phase asked for. The audit also caught the last
harness defect: every file it rewrote came back one byte shorter — its final newline — because the fence
stripper trims the block. `strip_code_block_as_file` now puts exactly one back, with a test, so a
rewrite that changes one line reads as a one-line diff.

Gates at Phase 8:

| Gate | Result |
| --- | --- |
| `cargo check -p spire-esp32 --all-targets` | clean |
| `cargo test -p spire-esp32` | 16 suites, 631 passed, 0 failed, 13 ignored |
| `cargo test -p spire-esp32 --lib` | 477 passed, 7 ignored |
| `cargo test -p spire-esp32 --test component_mutation_tests` | 1 passed — control green, five planted bugs caught |
| `cargo test -p spire-esp32 --test component_rollback_tests` | 1 passed — `files_reverted`, bytes identical |
| `cargo test -p spire-esp32 --test component_spec_tests` | 2 passed — thirteen specs resolve, six planted records refused |
| `cargo run -p spire-esp32 --example regenerate_component -- all` | 10/10 verified on both batches; second batch 5 up to date, no content drift but `st7789`'s new init-data assertion |
| `cargo fmt --check` | clean |
| `swift build --package-path ui/swift` | Build complete |
| `swift test --package-path ui/swift` | 58/58 |

### Two worlds in one window: Foundation and Project (Phase 9)

The window had four floating portals behind the icon rail — Configuration, Tools, RAG Knowledge and
the Component Library (which opened the library as a *project*) — beside the project workspace. That
made the rail a mix of two different kinds of thing: the application's own furniture (what the boards
and chips **are**) and the project you are building with them. A rail of glyphs also cannot say which
glyph asks which question, and "Tools" had drifted into `SpireMode` as if it were a mode of a project.

The split is now top-level, in the constant shell rather than in state a project owns:

- **`Workspace`** (`.foundation`, `.project`) is the one top-level choice, rendered as a segmented
  `[ Foundation | Project ]` bar above the pane area. It is deliberately *not* a `SpireMode`: Foundation
  is browsable with no project open at all, and the choice survives opening or closing one.
- **`FoundationSection`** (`.boards`, `.chips`, `.library`, `.knowledge`, `.tools`) is Foundation's own
  labeled navigation — the names are the point, so a 48px rail could not carry them. `FoundationView`
  lists the five sections beside the content and hosts the same views the portals used to open:
  `ConfigurationViewerView`, `ToolsOverviewView`, `LibraryViewer` and `RagView`. `ConfigurationViewerView`
  is hosted **twice**, once per kind: a board names the silicon it carries and a chip is what is left
  (`Platform.resolvedKind`), so "Boards" and "Chips" are separate screens rather than two headings in
  one list.
- **`LibraryViewer`** is new and **read-only**: it reads the whole list through one
  `project/componentStatus` call and stores nothing, so opening the screen cannot decide a contract
  nobody asked for. Editing is the Project workspace's work — its header has one honest button,
  "Open in Project", which runs the same `project/open` on the library root that the rail used to.
- The **icon rail is chrome only** now: Terminal, LLM Settings, Appearance. The three floating portals
  (`ConfigurationPortal`, `RagPortal`, `ToolsPortal`) and their rail buttons are gone; `TerminalPortal`
  and `SpecDesignPortal` remain the only window portals. `SpireMode.tools` is gone with the rail button.

`SpireBridge` gains `workspace` and `foundationSection`, held on the bridge rather than in
`FoundationView` so a round trip to Project returns to the section the user left. `openProject` sets
`workspace = .project`, because opening a project is a Project-world act — that is what "Open in
Project" means. The watcher's component-dot refresh is gated on `workspace == .project`: Foundation's
library view is read-only, so an analyzer scan there would be work without a reader. The status bar
names the world it is describing, because the same bar frames both and Foundation has no project to
name.

Gates at Phase 9:

| Gate | Result |
| --- | --- |
| `swift build --package-path ui/swift` | Build complete |
| `swift test --package-path ui/swift` | 70/70 |

### In-app help on the Boards and Chips screens (Phase 10)

The Boards and Chips screens are one viewer (`ConfigurationViewerView`) run twice, and each card
is named after the block it shows (`realized`, `provides`, `pins`, `companions`, `build`, `bsp`,
`device`, `library_hints`). A name alone does not say what "Carries" means or why "Realizes" and
"Provides" are two different lists, so reading the screen required knowing the schema.

Help now lives in the screens instead of the schema:

- A **"?" in the header** opens the screen's overview — what a board is versus what a chip is,
  and which card answers which question. The Boards screen opens the Boards topic, the Chips
  screen the Chips topic.
- A **"?" in each card header** opens that card's own document (Identity, Realizes, Provides,
  Pins, Carries, Capabilities, Build, BSP, Device, Library hints). An entry with no capability
  blocks shows a single **Capabilities** card, which gets the Capabilities topic.
- The prose lives in one place, `Models/HelpContent.swift` (`HelpTopic` plus the 12 topics in
  `HelpContent`), so a document is corrected without touching layout. It is plain English about
  what the fields mean — no YAML keys, graph edges or schema paths — and `HelpContentTests`
  pins the documents' *structure* (non-empty, opens with a level-1 heading, unique titles) rather
  than their wording.
- `Views/HelpPortal.swift` renders a topic as a floating, resizable `NSWindow`
  (`HelpPortal.open`), centered on the main window and keyed by title so a second click brings
  the open window forward instead of stacking another; the window is dropped from its registry
  on close and matches the app's color scheme.

Gates at Phase 10:

| Gate | Result |
| --- | --- |
| `swift build --package-path ui/swift -c release` | Build complete |
| `swift test --package-path ui/swift` | 77/77 (74 + 3 `HelpContentTests`) |

### Create, then design inside it (Phase 11)

An ESP-IDF application used to be the one row whose first question was a *file*: `CreateProjectSheet`
opened a `composition.spire`, reviewed it, and only then asked for a name and a place. The ordering was
the argument — approve a decomposition before a tree describing it exists — but it made an application
the one project that could not be created the way every other project is, and it put the design in front
of the project, the library and the board it belonged to.

Both halves are now the other way round.

**The form is one form.** `CreateProjectSheet` asks every type for a name and a place (and, for an
application, a library) and its button says Create. The composition field, the two "Open…" doors and the
review stage are gone from it; `primaryEnabled(isCreating:canCreate:)` is the whole rule, with no branch
by type. Creating an application writes a **skeleton**: `application_scaffold` with no spec, which is the
same tree with a blank `main/main.cpp`, a `REQUIRES` block that says it has not been designed, and — the
point — **no** `composition.spire`. A scaffold that wrote an empty one would be a tree claiming a design
it does not have, and the pane below could no longer tell an undesigned application from a designed one.

**The design moved to the pane that owns the tree.** `ApplicationDesignCard` replaces the read-only
design header in `ContextActionPane` and, when the tree states no composition, offers the step: open a
`composition.spire` (the core's `ParseComposition` and its six rules, unchanged), read the review, and
**Scaffold in detail** — apply the design to the library, scaffold from the approved spec, fill, verify
the tree against it, settle the managed dependencies, build. It is safe over a root that already exists
because the core already says so: `idf_projects::design_for_scaffold` never renders over a composition a
tree states, so re-scaffolding the skeleton gives *that* application its design rather than a second one.
A designed application keeps exactly the surface it had.

**One pipeline, two doors.** The sheet's `create()` body — ~250 lines of phases, the creation log, the
build's live stream and the repair loop — became `ApplicationAuthoring`, a `@MainActor @Observable` type
in `ViewModels/`. A sheet and a pane both draw it and neither owns it, so "designed at creation" and
"designed in the project" cannot drift into two accounts of what creating an application costs. The pure
rules it owns (`durationText`, `logStamp`, `shortBuildLine`, `buildPlatform`, `writableSteps`,
`designLibraryDisagreement`, `firstBuildNote`, `canCloseAfterBuild`, `buildFailureLogLine`) stayed pure
functions and stayed pinned, and `buildPlatformLogLine` now names where the decision is made
(`ApplicationAuthoring.run() platform: …`).

The two tests that pinned the old ordering were replaced rather than deleted quietly: the primary
button's rule is now "a name and a place, for every type", and the sheet-layout test asserts the inverse
of what it used to — an application's creation sheet is a **short form**, not a tall review. Four new
tests in `ApplicationAuthoringTests.swift` pin the pipeline itself against a scripted `UIBackend`: a run
with no design makes exactly one call (`createProject/Scaffold`, no `application`, no `designSource`, no
platforms), a reviewed design reaches `idf_apply_design` *before* the scaffold and the fill is asked
next, a refused composition leaves nothing to review, and "no composition" is an answer rather than an
error.

Gates at Phase 11:

| Gate | Result |
| --- | --- |
| `swift build --package-path ui/swift` | Build complete |
| `swift test --package-path ui/swift` | 89/89 (the previous 85 + 4 `ApplicationAuthoringTests`, with the two composition-first tests rewritten in place) |

### A library before the unit built against it (Phase 12)

A unit of an application was the one fill that could fail without saying why. Its header includes a
library component's header, its source calls what that header declares, and its host test is built
beside that component's seam — so an unfinished library component is not only a fact about the library,
it is a fact about every unit written against it. Which would be endurable if the build said so. It
does not: **a missing piece of scaffolding is not a compiler error at all.** A header that is not there
fails the *configure* (`cmake` cannot resolve the include), a seam that is not there fails the *link*
naming a symbol rather than a file, and a test with no `CMakeLists.txt` is not a failure — there is no
`ctest` target, so there is nothing to run. None of the three is a `path:line:col: error`, and that is
the only structure the modify spine counts. So the run wrote its files, found a host test it could not build
and no compiler error naming any file, and rolled everything back byte-for-byte: the tree exactly as it
had been, failed for a reason nothing in its output named.

**So the question is asked before anything is written.**
`subsystems/project/component_readiness.rs` answers it as a pure function of a path — no actor, no
await, no store — for two reasons: the compiler sees the tree, so the tree is the honest subject (a
record saying `Filled` over a directory with no header is still a component nobody can build against),
and a gate that had to open a store to answer would be a gate a preflight could not ask.
`tree_gaps(library_root, name)` names what `components/<name>` is missing, in the order a consumer trips
over it: the **contract** (`SPIRE.component.yaml` saying more than the manifest — the same five fields
`ComponentSpec::has_contract` counts, read off the *rendered copy* the tree carries, so a backfilled stub
that repeats its name and kind is the gap it is); the **header** (`include/<ident>.hpp`, the one file a
consumer `#include`s); the **seam** (`test/<ident>_bus.hpp`), but only when the manifest says *driver*;
and the **host test** (`test/CMakeLists.txt`), without which nothing about the component is checked on
this machine. A component the library does not have is one gap and the walk stops there, rather than
naming four files that could never exist — and a manifest that states no `SPIRE_COMPONENT_KIND` is a gap
of its own, since no fill can read such a component back.

`unit_gaps` resolves a unit's `uses` the way the design does, which is the part that is easy to get
wrong: a **published** unit or resource is a managed dependency the library neither holds nor writes; a
**board** resource is a part of the board and has no component at all; a unit that is not a component is
a peer reached through the wiring (`validate` refuses such a `uses` outright — that branch exists because
this is handed a spec rather than a verdict); and everything else — an `existing` or `stub` unit, a
`via: library` resource — is a directory to ask about. One component named twice is one directory and one
line in the answer. `refusal` turns the answer into the sentence a person gets instead of a rolled-back
run: which component, which file, and in what order to fix them.


The gate sits in `coordinator.rs`, on `idf_component_edit`, for an `actor` or a `stage` — a unit is
written from the design and compiled against the library, while a driver or a library component is
written from a datasheet and is nobody's dependency. It runs once the design is read and **before the
spec is backfilled and before there is a prompt**, so a refused run writes nothing on its way to being
refused; and it reads the library the *application* names (`set(SPIRE_LIBRARY_DIR …)` in its
`CMakeLists.txt`, the same line cmake resolves), falling back to the bundled library for a tree that
names none. A design-less tree is left to `unit_edit_request`, which refuses that by name and says more
about it than this could.

Deliberately not asked here: whether each dependency's own host test **passes**. That is the component's
own gate — the run `idf_component_edit` makes when the component itself is filled — and asking it again
would make one refusal wait minutes for a `cmake` it is not about. This asks whether there is something
to build against and something to run; the consumer's own host test is what proves it in the end.

Nine unit tests hold the four answers to their files, each removing one line from a complete driver
fixture and seeing that one thing named and nothing else; four integration tests in
`component_readiness_tests.rs` hold the resolution against a real library tree, including that the
**bundled library is complete enough to fill against** — the question a consumer would otherwise answer
by failing. One end-to-end test holds the failure itself:
`a_unit_is_refused_when_a_component_it_uses_was_never_filled` gives the fixture library its
`rolling_average` component whole (code and rendered record), removes the header from `air_quality`,
which `uses` it, and sees the run refused naming `rolling_average` and `include/rolling_average.hpp`,
the fake endpoint asked nothing at all, and the unit's header byte-identical to what it was. That test
had to fix its own fixture, which is the gate working: the library held the component's directory and no
record, and a consumer of that is exactly what it refuses.

Gates at Phase 12:

| Gate | Result |
| --- | --- |
| `cargo test -p spire-esp32 --lib` | 522 passed, 7 ignored (nine of them in `component_readiness`) |
| `cargo test -p spire-esp32 --test component_readiness_tests` | 4 passed |
| `cargo test -p spire-esp32 --test idf_component_edit_tests` | 5 passed — includes `a_unit_is_refused_when_a_component_it_uses_was_never_filled` |
| `cargo test -p spire-esp32` (every target) | 21 test binaries + the doctest target: 687 passed, 0 failed, 14 ignored |
| `cargo fmt --check` | clean |

## Phase 13 — the medium a unit is handed, and the design that said `stub`

The SEN66 reader is the first application to run the whole pipeline in one go — design, scaffold, fill,
build, host test — and it is the run that found the last of the scaffold's wiring defects. Its
`storage` unit wraps `sd_card`, and `sd_card` is a **medium**: its driver is
`SdCard(const char* mount_point)` with `FileHandle` for a seam, so there is no `sd_card::BusHandle` to
hand over — that type has never been in `sd_card.hpp`. The scaffold read the unit's `storage.*` role
through the device path and wrote a bus handle anyway; the fill wrote that handle for real, and the
`storage` host build went red.

The fix has two halves, and the second is what makes the first fire. `unit_devices` now resolves a
driver whose resource states a `storage.*` capability to the **mount point** its constructor takes, on
all four sites: the header takes `const char* sd_card_mount_point`, `board.hpp` states
`constexpr const char* kSdCardMountPoint = "/sdcard"`, `main/` reads it and passes it at `spawn`, and
the host test passes `"/sdcard"` in the same position. The fill's rules say the same thing in the same
words, so a repair cannot reintroduce the type. But a unit is only wired to its parts when the part is
one the **library carries** — `source: existing` — and the design said `stub`. So the medium path never
ran on the real design; only the prompt carve-out reached the fill, and the fill had to invent the
wiring the scaffold should have written. The design now says `existing`, which is the same fact its
resource already stated as `via: library`, and the library does carry it (`idf/components/sd_card`).
A unit declared `stub` still leaves its driver to the fill — that is what the word means — but the two
words have to agree with the resource, or the scaffold resolves a part the opposite way from the design.

Gates at Phase 13:

| Gate | Result |
| --- | --- |
| `cargo test -p spire-esp32 --lib` | 608 passed, 0 failed, 10 ignored |
| `the_sen66_reader_composition_scaffolds_into_the_tree_it_states` | scaffolds `sen66-reader/composition.spire` as it is — no in-memory flip — and compiles `main/main.cpp` and all four host tests against the real library, `sd_card/include` among the includes |
| `a_unit_that_wraps_a_storage_medium_is_scaffolded_with_its_mount_point` | the medium's four sites, and the scaffolded `storage.hpp`/`storage_test.cpp` compile against the real `sd_card.hpp` |
| `sen66-reader` end-to-end run | firmware builds clean, host tests pass; `storage.hpp` takes the mount point, `board.hpp` states `kSdCardMountPoint`, `main.cpp` passes `board::kSdCardMountPoint` |

## Phase 14 — where a `source` comes from, and why the word has to agree with the library

Phase 13 fixed the wiring and then fixed the *data*: `sen66-reader/composition.spire` was edited to say
`source: existing` for `sd_card`. The edit did not hold. A design is kept in the memory graph and
re-serialized from it, so the next run put `stub` back — and the run that wrote the correct tree
(`board.hpp` with `kSdCardMountPoint`, `storage.hpp` taking the mount point, `main.cpp` passing it)
did so against a composition that still said `stub` on disk. A fix that lives in a file the tool
rewrites is not a fix, and the test that pinned it went red the moment the graph was written out again.

The root cause is that `source` is a **claim about a library**, and nothing held it against one:

* the design step guesses it (`brief_request` is read before a library is chosen, and the composition
  is authored without the library's components in hand);
* `component_plan` reads `stub` + "the library has it" as `present` and says nothing — which is right,
  because a stub an earlier round wrote is the ordinary state, so nothing surfaced the contradiction;
* `unit_devices` writes a unit's device handle **only** for a component that is `existing`, so the
  wrong word is exactly what leaves a device unreached.

The rule is now in code rather than in any file. `application_spec::reconcile_sources` sets every
component unit that is not `existing` or `published`, whose same-named resource is reached
`via: library`, and whose name the library carries, to `existing` — and **returns** each correction
instead of swallowing it. `idf_projects::reconcile_sources_with_library` gives it the only library a
tree can name (`set(SPIRE_LIBRARY_DIR …)` in the application's own `CMakeLists.txt`; no namesake, no
correction) and the sentence to report. `resolve_design` applies it to **both** designs it compares,
so one word out of date is not read as "a different design", and then:

* `application_scaffold` writes `REQUIRES`, the board facts, the record and the wiring from the
  corrected design, so the medium's four sites fire because the design now says `existing`;
* `store_accepted_design` stores the corrected design in the graph — the durable half: the word no
  longer comes back on the next run;
* `ScaffoldDesign::reconciled` tells the person, through the wizard's `design_warning`, which component
  was corrected and which file states it. The composition's text is left exactly as written, because
  it is the person's file and rendering over it would lose their comments; what changed is what the
  tool *concludes* from it, and now it says so.

The authoring half is `ComponentPlan::notices`: `idf_apply_design` answers the model that wrote the
design with "the library already contains `sd_card`, but this design marks it as still to be written —
mark it `source: existing` so it gets connected". A notice rather than a problem, and deliberately not a
refusal: the apply is idempotent, and a design whose stubs an earlier round wrote is in the ordinary
state — the *word* is what is out of date, and this is the one point where the design is authored with
the library's facts in hand.

### The words, and a file that learns

Two things were still wrong with the phase above, and both were about the person reading it rather than
the rule. The first was the **wording**: "its `source` claims were set against the library before
anything was written" is a sentence for someone who already knows what a `source`, a claim and the
library are — which is exactly the person who does not need it. The report now says what happened and
what to do in the words the file itself uses: a component marked `stub` that the library already
contains is `existing`, so the file should say so, because **a component left as a `stub` is never
connected and the device would be silently missing**. The same rewrite reached `idf_apply_design`'s
notice and `SourceCorrection::sentence`, so the wizard, the log and the model are told one thing in one
way.

The second was that the correction never **landed**. It was made in memory, stored in the graph and
reported — while `composition.spire` went on saying `stub`, because the scaffold's rule is that a
composition a person may have edited is never rendered over. That rule is right and stays (a comment
cannot survive `serde_yaml`); what it needed was the distinction it was missing: **a file that renders
back byte for byte holds nothing but the design** (`parse_composition` then `render_composition`), so
there is nothing of a person's in it to lose. `resolve_design` answers that as
`ScaffoldDesign::heals_composition`; `project_creation::materialize_scaffold_files` writes the corrected
design over the file only when it is true; and the report says which happened — so a person is never
told to change a file that was already changed, and never told it is done when it is not.

`docs/glossary.md` is the third piece: the vocabulary in the words the messages use, so a message that
says "component", a directory that says `components/` and a design that says `source:` are the same
three things said once.

Gates at Phase 14:

| Gate | Result |
| --- | --- |
| `cargo test -p spire-esp32 --lib` | 613 passed, 0 failed, 10 ignored |
| `cargo test -p spire-esp32` (every target) | 24 binaries + the doctest target: 780 passed, 0 failed, 20 ignored |
| `a_component_the_library_carries_is_resolved_as_existing` | a tree whose composition says `stub` for a component the library carries resolves to `existing`, reports it, and scaffolds `kSdCardMountPoint` into `board.hpp`, the mount point into `storage.hpp` and `main.cpp`; with no library named, nothing is corrected and the design is left as written |
| `a_stub_the_library_carries_is_set_to_existing` | the rule, its idempotence, and the sentence it reports — which names the component, the word to write, and what leaving it costs |
| `a_source_is_only_corrected_against_the_library_the_design_reaches` | `via: board` is not a claim about the library, `published` is a managed dependency, and an unstated source is corrected as unstated |
| `a_composition_the_tool_wrote_is_the_one_it_corrects_in_place` | the flag that lets the write correct the file: a composition rendered by this tool does not carry a comment, so `heals_composition` is true and the report says the change is already made; the same design with one comment appended is the person's, so the flag is false and the report asks them |
| `a_composition_that_is_the_tools_own_render_is_corrected_in_place` | the write itself: the corrected design is written over a canonical composition, the file parses back to it, and it stays locked for the fill phase |
| `the_sen66_reader_composition_scaffolds_into_the_tree_it_states` | resolves the real design against the real library, so it now fails if the **rule** regresses rather than if a file's word drifts |
| `cargo fmt --check` | clean |

## Phase 15 — the crate owns its state; nothing is shared or global

The design prompt says the framework is "isolated actors that own their state and exchange typed
messages over channels (no shared mutable state)" (`spec_design.rs:521`). That sentence was true of
the C++ the crate writes and not of the crate itself: `ffi.rs` kept the whole actor system in a
`static Lazy<Mutex<Option<AppState>>>` behind an `AtomicBool`, the platform catalogue was a
`static REGISTRY: OnceLock<RwLock<Vec<Platform>>>` a startup phase had to seed, and the build list
gave every spawned task a slot in an `Arc<Mutex<Vec<Option<Value>>>>`.

The first move was the `Arc`s that only existed because a field is written through `&self`
(`c8266c8`). `CoordinatorMessage::SetFfiDeps` now hands the coordinator a `Box<FfiSharedState>`
(sole owner from then on), `spec_design_sessions` is a `Mutex<HashMap<..>>` on the coordinator
rather than an `Arc` around one, and `component_flow` is a plain `Option<ComponentFlow>` — the
`Mutex` there had guarded a value no other task could reach.

Then the code nothing ran was deleted, rather than kept behind a lock:

| Removed | Commit | Why it could go |
| --- | --- | --- |
| the AST printer's measurement harness (900 lines) | `ed424a9` | it scored the printer; no caller, no test, no tool |
| `build/build_orchestrator.rs` (702) and `planning/error_analyzer.rs` (441) | `4044a18` | build-fix actors nothing spawned; `tests/actor_tests.rs` lost the 542 lines that only exercised them |
| `platform::REGISTRY`, `set_registry`, `graph_registry` | `7d67501` | the catalogue is read, not cached: `Platform::from_registry` (`platform.rs:490`) loads the stores on each call, and `from_catalogue` (`:502`) is the pure half the tests drive — there is no second copy to drift |

`ffi.rs` was the last interior mutability (`7dc0397`). `INITIALIZED: AtomicBool` and
`STATE: Lazy<Mutex<Option<AppState>>>` are one `static STATE: OnceLock<AppState>` (`ffi.rs:106`), so
`init_actor_system` is `STATE.get_or_init(build_app_state)` (`ffi.rs:238`) and the four entry points
read it without taking anything; nothing shuts the system down, so the `Option` and the poison
recovery modelled a state that never occurred. The UI event stream moved into an `EventStreamActor`
(`ffi.rs:125`) of the same structure as `BuildEventLogActor`: `AppState` holds a
`Sender<EventStreamMessage>` and the `broadcast::Receiver` is a cursor the actor owns, which is how
it is `Send` without a `Mutex`. `spire_wait_for_event`'s contract is unchanged, and `once_cell` left
the dependency list.

The build list (`a7b6d8c`) was the one shared vector the sweep still had: `project_build.rs` gave
every spawned build task a slot of an `Arc<Mutex<Vec<Option<Value>>>>`, so each task could re-emit
the full widget — locking, and awaiting the emit while holding the lock, twice per build — and the
vector was never read after the join. Each task now sends its `(index, item)` transition over an mpsc
channel; a single owner task (`project_build.rs:426`) holds the vector and emits the snapshot, and
`handle_build` drops its sender (`:604`) and awaits the owner after joining the workers. The ordering
is what it was: a build's two sends stay FIFO on one sender, and the snapshots are serialized by the
one task that emits them.

What is left, and why it stays:

- `ffi.rs` `STATE: OnceLock<AppState>` — written once and immutable after; the alternative is a state
  handle threaded through a C ABI that has nowhere to thread it.
- `lib.rs` `PLATFORM_DIR_TEST_LOCK` — `#[cfg(test)]`, serializing the tests that set a process env var.
- the `Mutex`es on a struct's own fields written through `&self` — `FfiSharedState`, the
  coordinator's `spec_design_sessions`, `CoordinatorAutofix`, `CoordinatorComponentModify`,
  `CodeDriver`, `AutofixAdapter` — and the `#[cfg(test)]` mock-LLM fixtures. Each is created, used
  and dropped by one task; none is reachable from another.

Gates at Phase 15:

| Gate | Result |
| --- | --- |
| `cargo test -p spire-esp32` | 913 passed, 0 failed, 20 ignored |
| `cargo check -p spire-esp32 --all-targets` | clean |
| `cargo clippy -p spire-esp32 --all-targets` | lib 17 warnings, the pre-existing baseline; 0 in `ffi.rs`, `platform.rs`, `project_build.rs` |
| `cargo fmt --all -- --check` | clean |

## Phase 16 — a requirement is stated on the component, once

The scaffold already had the right structure — *one fact, one renderer, read by many* — except for one
layer: **component-specific knowledge written as code**, in three places, in three spellings, for one
component. The plan is `docs/component-requirements-rationalisation-plan.md`; this is what it cost.

| Requirement | Where it was written | What it hardcoded |
| --- | --- | --- |
| `sdkconfig` lines | `required_radio_sdkconfig` (`idf_projects.rs`), via `provides_bluetooth` | `CONFIG_BT_ENABLED=y`, `CONFIG_BT_NIMBLE_ENABLED=y` |
| the host seam | `bluetooth_host_seam` → `BleHostSeam` | `ble::Host`, `ble::NimbleHost`, `ble::test::FakeHost`, `ble_host.hpp`, `ble_nimble.hpp` |
| host-test include | `unit_test_manifest`'s `uses.iter().any(\|used\| used == "ble")` | `flatbuffers/include` |

Worth being exact about the word: `ble` is the *only* component with any of the three, so nothing
here was wrong. It was the part of the generator that would have to be edited to add a second
component reaching the same hardware — and a second one is the kind of thing an author writes.

**Move 1** was the build file's structure. The three inline `sdkconfig` appends in
`application_scaffold_with_board` are one `sdkconfig_block(application)` (`idf_projects.rs:540`)
beside `requires_block` / `framework_block` / `library_block`, so every build file is a template plus
a block function rather than a template plus appends in the middle of a scaffold. `CONFIG_FILE`'s own
comment already said the template states what is about *the shell*; now the block states what the
design adds to it, and an empty block keeps the template byte for byte.

**Move 2, Phase A** put the three facts in one table. `component_rows::Requirements`
(`component_rows.rs:373`) is `{ kconfig, seam, host_test_requires }`, `HostSeam` (`:343`) is the seven
names, and `requirements_for(id)` (`:448`) is the one reader. The three sites became readers:
`required_sdkconfig` (`idf_projects.rs:520`) collects `kconfig` lines and dedupes them across units,
`host_seam` (`:4473`) takes the seam off whichever component states one, `unit_test_manifest`
(`:6174`) adds `host_test_requires` roots to a host test's include path. `provides_bluetooth` — the
function all three had to consult — is deleted; its last caller, `unit_unnameable_components`'s
filter (`:4487`), now asks the seam for itself, which is the question it was actually asking.

Two neighbouring consts were **left alone**, and the plan recorded why rather than moving them:
`C_LIBRARY_NAMES` is a property of an *identifier* (`clock`, `time`, `malloc` collide with the C
global scope), and it sits beside `unit_namespace`, the half that applies it — moving it next to
`ident_of`, 6,700 lines away, would separate a rule from its only reader. The `type:` rule for a
wrapped library is already generic in `unit_unnameable_components` and irreducible: a directory name
cannot tell you which class a header declares.

**Move 2, Phase B1** gave the spec the structure to *state* a requirement, with no output change.
`ComponentSpec` gained three fields — `kconfig`, `seam` (`ComponentSeam`, `component_spec.rs:254`) and
`host_test_requires` — three anchor properties (`P_KCONFIG`, `P_SEAM`, `P_HOST_TEST_REQUIRES`,
`:103`), and the round trip through `decompose` / `from_anchor` the other fields already had. All
seven seam names are required and none is `skip_serializing_if`: a seam with no `param` would be
handed to a constructor as an unnamed argument, so a `seam:` block missing one **fails to parse**
rather than arriving half-stated. `validate` (`:388`) refuses three things it is the right place for:

- a `kconfig` line that is not a `CONFIG_…=…` line — `idf.py` silently ignores a malformed line, so a
  requirement nobody applies would read as one that is met;
- a **driver** stating a seam — a driver is handed its bus handle and takes no board facts, so a seam
  is the way in only for a component that owns no bus;
- a seam with a blank name, naming the field, because all seven are written into a header, a `main/`
  and a unit's own host test.

`has_contract` deliberately does **not** gain the three: a requirement is not a word anyone wrote
*about* the component, it is what the build must be told, so a component whose only content is
`kconfig` is still a stub. `component_provenance` gained them where the comparison lives —
`states_everything` (`component_provenance.rs:399`, which decides whether one record may adopt
another) and `field_disagreements` (`:449`, which puts two statements side by side and says what
differs). A seam disagrees whole rather than field by field: `ComponentSeam`'s `Display`
(`component_spec.rs:274`) writes all seven labelled names, so the sentence is the two declarations,
not a boolean.

**Move 2, Phase B2** put the requirement on the row it belongs to. `Row` gained
`requirements: &'static Requirements` (`component_rows.rs:65`), stated on each of the table's
twenty-one rows — `&EMPTY_REQUIREMENTS` (`:385`) on twenty, `&BLE_REQUIREMENTS` (`:406`) on `ble` —
and `requirements_for` collapsed to

```rust
row_for(id).map(|row| row.requirements).unwrap_or(&EMPTY_REQUIREMENTS)
```

so the `match` on the identifier is gone, and with it the last place the table and its requirements
could disagree about which components exist. `spec_from_row` (`:459`) projects the three fields, so a
spec built from a row states what the row states — and `idf/components/ble/SPIRE.component.yaml`
gained its three blocks, re-rendered rather than hand-edited: the test asserts the file is byte for
byte `render_yaml(spec_from_row(row))`. It is the only rendered copy that changed, because the other
twenty skip empty fields.

**What this does not buy, said plainly.** `idf_projects` holds no `ComponentSpec` and no store handle
— it reads the catalogue — so the YAML is a *record* of the requirement, not the thing the scaffold
reads. Making the graph authoritative at scaffold time would mean threading the project's component
specs into the scaffold; that is a third move, out of scope here and worth stating so that nobody reads
the phase as having done it. What it does buy is the property the goal named: the requirement is stated
once, on the component it belongs to, in the code table and in the file a person opens.

Tests written for it, each with the failure it exists to catch:

| Test | What it pins |
| --- | --- |
| `ble_states_the_stack_the_host_and_the_include_its_host_test_needs` | the table entry itself: two `CONFIG_BT_*` lines, the seven seam names, `flatbuffers/include` |
| `a_requirement_is_found_by_the_component_identifier_and_by_nothing_else` | `Ble` answers `ble`; `ble_publisher` — a unit, not a component — answers nothing |
| `a_requirement_is_stated_once_per_component_not_once_per_unit` | `ble` and `BLE` in one composition state the lines once, in the component's own order, and `ble_publisher` states none |
| `a_seams_names_cross_into_a_spec_unchanged` | `HostSeam::to_spec` is the only direction: seven `&'static str` out to seven `String`s, nothing lost |
| `a_row_spec_carries_what_its_row_requires` | B2: what a row states and what a spec built from it states are the same three facts |
| `the_copy_beside_ble_states_what_its_row_states` | the acceptance: the shipped copy parses to `spec_from_row(row_for("ble"))` **and** re-renders to the same bytes, so the file is the projection rather than a hand-edit that merely parses alike |
| `a_spec_that_states_a_requirement_survives_its_graph` | B1's round trip, both ways: `reconstruct(decompose(spec))` is the spec, and `parse_yaml(render_yaml(spec))` is too — plus the three YAML keys as written |
| `a_kconfig_line_that_is_not_a_config_line_is_refused` | the refusal, and the sentence naming the line |
| `a_driver_states_no_seam` | the taxonomy refusal: a driver is handed its bus handle, so a second route in is a contract that lies |
| `a_blank_seam_name_is_refused` | the blank-name refusal names the field |
| `a_seam_missing_one_of_its_names_is_refused` | the block fails to *parse*, so a seam cannot arrive half-stated |
| `a_copy_written_before_requirements_still_parses_and_renders_as_before` | no migration, on the real `sht20` copy: a spec with none of the three parses and re-renders to the bytes the tree wrote |
| `two_records_that_differ_about_a_requirement_are_reported` | `field_disagreements` names the differing `kconfig` line and both sides |
| `a_copy_that_names_another_host_is_reported_against_the_record` | a drifted `fake_type` is one disagreement, reported as the two seams |

The acceptance had to be written in B2 rather than found: `component_status` was the wrong home for
it, because it compares a *library's* components against the graph, and `ble` has no graph record in
the vendored library — the row and its copy are a question only the catalogue can answer.

Gates at Phase 16:

| Gate | Result |
| --- | --- |
| `cargo test -p spire-esp32 --lib` | 742 passed, 0 failed, 7 ignored |
| `cargo test -p spire-esp32` (every target) | 30 targets: 959 passed, 0 failed |
| `cargo check -p spire-esp32 --all-targets` | clean |
| `cargo clippy -p spire-esp32 --lib` | 16 warnings, the pre-existing baseline; none in `component_rows.rs`, `component_spec.rs` or `component_provenance.rs` |
| `rustfmt --edition 2021 --check` on the edited files | clean, run per file: a repo-wide `cargo fmt` reflows unrelated files, which is a separate change |

One rendered file changed in the whole phase — `idf/components/ble/SPIRE.component.yaml`, +13 lines —
and no generated C++ moved. The seam, the `sdkconfig` lines and the host-test include were already
correct; they now come from one statement of the fact rather than three spellings of it.

## Phase 17 — a requirement is the catalogue's where it speaks, and the record's where it does not

Phase 16 ended on a sentence this phase is the answer to, so it is worth quoting: *`idf_projects` holds
no `ComponentSpec` and no store handle — it reads the catalogue — so the YAML is a record of the
requirement, not the thing the scaffold reads.* True, and what it left unsaid is what that made the
record: a second statement about the build that **nothing compared to the first**. `ble`'s copy could
have said `CONFIG_BT_ENABLED=n` — or the seam's `fake_type` could have named a class that does not
exist — and the audit, the row's mark and the shipped-spec test would all have called it clean, because
every check read the spec and none read the table.

The plan is `docs/graph-authoritative-scaffold-plan.md`. The decision it states is the one word that was
missing: **who owns which field**.

| Field | Authority | Why |
| --- | --- | --- |
| `kconfig`, `seam`, `host_test_requires` | the catalogue (`Row.requirements`) | the scaffold writes them into `sdkconfig`, the include path and both ends of the seam, so a record that states them differently describes a build nobody gets |
| `description`, `provides`, `invariants`, `roles`, `device`, `facts`, `source` | the graph | a row seeds some at mint time and constrains none of them afterwards |
| the rendered copy | neither — a projection | the graph is written by `write_component_spec_file`; drift is what `record_disagreements` reports |

**Amended by Phase 25.** The projection row is now enforced rather than reported: `record_disagreements`
is deleted, a copy that is not `render(graph)` is **stale** and regenerated (`stale_projection`), and
nothing about the copy is a finding about the record. The three rows above it are unchanged.

That table is also why the repair rules had to say one more thing. Rule 4 refuses to settle two records
that each state a contract, because picking one would be the largest write in the app behind the
smallest verb — but a **row is not an author's opinion**. It is the build's own behaviour, already
applied, so the disagreement is computable rather than a judgement and the repair may settle it. It
*has* to: `corrected_problems` re-checks every correction, and a finding no correction can clear would
turn every repair on that component into a permanent refusal — the orange row the door exists to clear.

**`component_rows::state_requirements_on`** (`:468`) is the projection *into* a record, beside the one
*out* of a row (`spec_from_row`, `:459`). Both find the row by the component's own name (`row_for` →
`ident_of`), and a test asserts they state one thing for every row — otherwise a repair could correct a
record into a structure the projection beside it would never produce. A component the table does not describe
is left exactly as it is: no row means no second opinion.

**`component_provenance::catalogue_disagreements`** (`:292`) reports every way the three fields differ,
as sentences in `field_disagreements`' structure, the row's side first. Pure — one table lookup, no read of
the tree — and composed into `provenance_problems` (`:184`) rather than living beside it, so the audit,
the repair's `problems`, the row's mark and the shipped-spec test all report it in one list, in one
vocabulary. It is silent for a component the table does not describe, which is what keeps a library's own
components from being told they require nothing.

**`RepairKind::Requirements`** (`:710`) is tried **first**, and every other correction is built on
`intended = spec + the row's requirements`: a document, an adopted record or a re-rendered copy that kept
a stale requirement would be refused by `corrected_problems` for a field it was not correcting. The
adopt branch re-states them on the copy it takes, because an adoption is the author's record of
everything *but* the requirement. And the branch itself is held to `copy_states_nothing_new`, the guard
every write that renders the copy is held to: a copy stating something the graph does not hold is never
rendered over, so that case falls through to the adopt, which states the copy's words *and* the row's
requirement — a correction never trades one for the other.

**`implied_component_spec`** (`component_persist.rs:499`) mints with the row's three fields, because a
spec this tool invents should not disagree with the build on the day it is written. A copy that *is*
there is left exactly as its author wrote it — a stale one is reported and corrected, never rewritten by
a read, which is the line Phase 16 drew around prose the author wrote.

Nothing rendered changed. Only `ble` states a requirement, so a drift in it is the only one this class
can report, and every other component's three fields are empty on both sides — which is also why no
`SPIRE.component.yaml` moved.

Tests written for it, each with the failure it exists to catch:

| Test | What it pins |
| --- | --- |
| `every_row_states_its_requirements_on_a_bare_spec` | the two projections state one thing for every row — and every row's name round-trips through `row_for`, so a row the lookup cannot find fails here rather than silently stating nothing |
| `a_component_the_table_does_not_describe_keeps_the_requirements_it_has` | the projection into a record writes nothing it was not told |
| `a_record_that_states_the_catalogues_requirements_disagrees_about_nothing` | the check accepts the state every row-seeded spec is in, asserted *through* `spec_from_row` so the projection and the check cannot drift apart |
| `a_record_that_states_other_requirements_is_reported_field_by_field` | three sentences, both sides named, in the row's direction |
| `the_check_reports_the_requirement_beside_the_tree_and_the_corpus` | the composition: `provenance_problems` reports it, so every reader of that function does too |
| `a_component_the_catalogue_does_not_describe_disagrees_about_nothing` | the catalogue's silence is not an answer |
| `a_repair_takes_the_requirement_from_the_catalogue_the_build_applies` | the whole door, through the real actors: three findings, `repair: "requirements"`, the store and the rendered copy both carrying the row's lines, and a second audit clean |
| `a_repair_that_adopts_the_trees_copy_still_states_the_catalogues_requirement` | the guard and the invariant together: a copy stating more is adopted rather than rendered over, and the write that adopts it states the author's invariant *and* the catalogue's `kconfig` in one record |

Gates at Phase 17:

| Gate | Result |
| --- | --- |
| `cargo test -p spire-esp32 --lib` | 748 passed, 0 failed, 7 ignored (742 at Phase 16 — six new tests) |
| `cargo test -p spire-esp32` (every target) | 30 targets: 967 passed, 0 failed (959 at Phase 16 — eight new tests, two of them integration) |
| `cargo check -p spire-esp32 --all-targets` | clean |
| `cargo clippy -p spire-esp32 --lib` | the pre-existing set, unchanged: 16 `warning:` lines, Phase 16's count exactly (the crate reports 15 and then its own summary line); none in `component_rows.rs`, `component_persist.rs` or `component_provenance.rs` |
| `rustfmt --edition 2021 --check` on the edited files | clean, run per file — the same discipline as Phase 16 |
| rendered files | none changed: no renderer was edited, and every test that re-renders the shipped tree — the spec round-trips and the scaffold goldens — passes unchanged |

**What is still not true, said as plainly as Phase 16 said its own.** The scaffold still reads the
catalogue, not the graph: a library's own component that states a `CONFIG_*` line, a seam, or a
host-test include root has the requirement **dropped from every build made from that library**, because
`requirements_for` answers `EMPTY_REQUIREMENTS` for a name the table does not hold. Phase 17 makes that
fact visible where it is written down; it does not make it apply. The plan's Move 2 — the row where it
describes the component and the record otherwise, threaded through `ScaffoldBuildConfig` from the caller
that holds `mg_tx` — is what would, and it is written down rather than done. Nothing here checks a row
against the framework's own headers either: `flatbuffers/include` and `ble_host.hpp` are the catalogue's
word against the tree's, so a requirement's *authority* is settled while its *truth* is one moved header
away from being wrong.

## Phase 18 — the scaffold applies the record where the catalogue is silent

Phase 17 ended on the sentence its own plan's Move 2 was the answer to: *a library's own component that
states a `CONFIG_*` line, a seam, or a host-test include root has the requirement dropped from every build
made from that library*. This phase is that fact applied, and it is the first time the graph reaches the
scaffold at all — not as an authority over the catalogue, and not as a store the scaffold opens, but as
the second speaker on three fields, heard exactly where the catalogue is silent.

**The rule, in one function.** `component_rows::stated_requirements(component, &specs)` (`:547`) — the
**row** where the table describes the component, the **record** `specs` holds where it does not, nothing
when neither speaks. Not *the record always*: a record of a component the catalogue describes may predate
the row (Phase 17's repair is the fix), and letting it win would drop `ble`'s `CONFIG_BT_*` from every
build made from a library whose record was stale. Not *the row always* either: a component the table never
heard of states its requirement in its own record, and a scaffold reading only the table builds it without
one and says nothing. It answers in a `StatedRequirements` (`:497`), owned on both sides — a row's
`&'static str`, a record's `String` — because the phase that writes a build file needs one form.

**The three sites read it.** `required_sdkconfig` (`idf_projects.rs:522`), `host_seam` (`:4549`, now
returning an owned `ComponentSeam`) and `unit_test_manifest` (`:6266`): the same three sites Phase 16 put
in one table, with `requirements_for` replaced by the resolver and one `&[ComponentSpec]` threaded down to
each of them through the functions that write a header, a `main/` and a unit's test.

**The records come from the caller.** `application_scaffold_with_answers` (`idf_projects.rs:661`) takes
`ScaffoldAnswers { board, components }` (`:600`); `application_scaffold` and
`application_scaffold_with_board` keep their signatures and hand the catalogue alone, which is why every
golden renders byte for byte and the new capability is a function a caller has to ask for on purpose. Both
`ScaffoldBuildConfig` messages (`build/mod.rs:224`, `build_manager.rs:217`) gained
`components: Vec<ComponentSpec>`, resolved on the `project_creation` side
(`library_component_specs`, `:1434`) through
`component_persist::stated_component_specs_with_unreadable` (`:322`):
`components_of(root)` in order, one `load_component_spec` each, and a component with no record **absent**
rather than empty, because a record implied by a read would be a requirement nobody wrote. The router
(`build_manager.rs:3278`) forwards the field untouched — it is the one place that could not resolve it,
since a relative library path means nothing without the project root it is relative to.

**The gate, now tested — and the one silence it used to keep.** `library_component_specs` decides *which*
records a scaffold may read: the library's root, an `idf_application` structure, and the graph's handle.
It had no test of its own — three eager refusals and one delegation, covered from the other side only. Three
now hold it. `a_scaffold_without_the_three_facts_reads_records_from_nowhere` puts each refusal to an empty
answer *and* to silence; `the_scaffolds_gate_hands_over_this_librarys_records_and_says_nothing_when_it_read_them`
takes the same library, graph and structure a real plan hands over, and asserts what comes through the door
is what the scaffold writes — the probe's `CONFIG_*` line and include root through `stated_requirements`,
the catalogue still answering for `veml7700`, and a root with no components answering empty and quiet; and
`a_store_that_cannot_answer_is_named_in_the_warning_the_scaffold_carries` reaches the one failing state the
read has, with a graph channel that exists and cannot answer, and holds the sentence to naming *every*
component it lost, in the tree's own order.

The delegation is where this phase had left its only silence. `stated_component_specs` `warn!`ed and
dropped a component whose record would not load: right for the build — a store must not fail a scaffold —
and wrong for the person, because a requirement they wrote was then absent from their tree with nothing
said anywhere but a log. So the read answers with two things now
(`stated_component_specs_with_unreadable`, `component_persist.rs:322`): the specs, and the components it
could not answer for. `library_component_specs` turns a non-empty second value into
`ScaffoldSpec.records_warning` (`build_manager.rs:114`), the sibling of `design_warning` — the same wire
structure (`#[serde(default, skip_serializing_if = "Option::is_none")]`), the same verbatim rendering in the
wizard beside the design note, and the same hand-back in `SpireBridge.scaffoldSpecJSON`, so a run that
plans, scaffolds and fills cannot lose the sentence in the middle. It is set on **one** condition, a failed
read. A library with no records, an application with no library, and a flow with no graph handle stay
silent, because those are the ordinary absences every scaffold had before a record could be read, and a
banner for each of them would be noise that teaches a person to ignore the one that matters.

**One check kept its old signature on purpose.** `spawn_argument_gaps` holds a written `spawn` to
`expected_spawn_args`, and the seam's argument is caught by the constructor's own **arity** rather than by
the expected list: a call that drops the host and a call that invents one both fail
`constructor_arities`, with or without a record stating the seam. So that check resolves the catalogue
alone (`expected_spawn_args(..., &[])`) rather than growing a second way to answer a question the header
already answers.

**Nothing rendered moved**, and the reason is the rule: `ble` is the only component stating a requirement,
the catalogue describes it, so its requirement resolves to the row — exactly what the scaffold read
before. The one output that changes is a library's own component, and there is none in this tree that
states one.

**The last thing Phase 17 left open, cut where a read can cut it.** Phase 17 closed on "its *authority* is
settled; its *truth* is a compile's to check", and half of that is now a row's to check instead: `seam` and
`host_test_requires` name **files in this tree**, so a row naming a header that is not there, or an include
root that is not a directory under `components/`, is a finding at the row rather than a build error three
layers from the line that is wrong — and the seam's three headers are held to declaring the three classes
the seam names, so a rename is caught where it is written. `kconfig` keeps Phase 17's sentence: no read
here can say whether a symbol switches a stack on.

Tests written for it, each with the failure it exists to catch:

| Test | What it pins |
| --- | --- |
| `the_catalogue_answers_where_it_describes_the_component_and_the_record_where_it_does_not` | the rule, both halves on one call: `probe`'s record is what the build is written from, and a stale `ble` record loses to the row on all three fields |
| `a_component_the_catalogue_does_not_describe_states_its_requirements_in_the_build` | the three sites through the real scaffold — `CONFIG_PROBE_ENABLED=y` in `sdkconfig.defaults`, `probe::Host&` in the unit's header and `probe::RealHost` in `main/`, `probe_extras/include` on the unit test's path — and the same design with no records emitting none of them |
| `the_scaffolds_records_are_this_librarys_stated_specs_and_nothing_else` (integration) | the read the scaffold's records come from, through a real graph: the tree's order, a component with a directory and no record **absent**, a component the catalogue describes still answering from the row, and another library with the same directory reading nothing |
| `every_requirement_the_catalogue_states_is_a_path_this_tree_has` | the requirement's **truth**, where a read can reach it: `ble`'s seam resolves in `include/` *and* `test/`, its real header declares `NimbleHost`, the fake declares `FakeHost`, the abstract header declares `Host`, `flatbuffers/include` is a directory under `components/`, and every `CONFIG_*` line is a line `sdkconfig` reads |
| `a_scaffold_without_the_three_facts_reads_records_from_nowhere` | the gate's three refusals and their **silence**: no library root, a structure that is not an application, and no graph handle each answer with no records and **no warning**, because an ordinary absence is not a fault |
| `the_scaffolds_gate_hands_over_this_librarys_records_and_says_nothing_when_it_read_them` (integration) | the gate with all three facts real, through a real graph: the records the read returns, the probe's `CONFIG_*` line and include root through `stated_requirements`, the catalogue still answering for `veml7700`, `None` because nothing failed, and a root with no components answering empty and quiet |
| `a_store_that_cannot_answer_is_named_in_the_warning_the_scaffold_carries` (integration) | the fail-open path, held open: a graph channel that exists and cannot answer yields no records — not invented ones — and the exact sentence naming `probe, veml7700`, the one `ScaffoldSpec.records_warning` carries and the wizard shows verbatim |

Gates at Phase 18:

| Gate | Result |
| --- | --- |
| `cargo test -p spire-esp32 --lib` | 752 passed, 0 failed, 7 ignored (751 when the phase's first half landed — one more, for the gate's three refusals) |
| `cargo test -p spire-esp32` (every target) | 30 targets: 974 passed, 0 failed (971 at the phase's first half — three new tests: one in the library, two integration) |
| `cargo test --all-targets` (the workspace) | 37 targets: 974 passed, 0 failed, `EXIT 0` |
| `cargo check -p spire-esp32 --all-targets` | clean |
| `cargo clippy -p spire-esp32 --lib` | the pre-existing set, unchanged: 15 `warning:` lines plus the crate's summary, Phases 16 and 17's count exactly; none in `component_rows.rs`, `component_persist.rs`, `project_creation.rs` or the lines this phase wrote in `idf_projects.rs` |
| `rustfmt --edition 2021 --check` on the edited files | clean, run per file — the same discipline as Phases 16 and 17 |
| `swift build` and `swift test` (`ui/swift`) | 163 tests passed, 0 failed, `EXIT 0`: `records_warning` decodes by its own key, round-trips through the bridge's spec JSON without turning `None` into `null`, and the wizard draws it beside `design_warning` |
| rendered files | none changed: `ble` resolves to its row, and no other component states a requirement |

**What is still not true, said as plainly as Phases 16 and 17 said their own.** Four things — one of them
now closed as far as a read can close it, one of them no longer silent, none hidden by this phase:

- **A caller that resolves nothing still gets the catalogue alone** — honest rather than degraded, and
  unchanged: the *application* scaffolded through `application_scaffold` (the entry point every test uses)
  can never apply a record, and the two production paths resolve records only when the graph handle and
  the library root are both in hand. What is new is that the last of those is **said**: a store that could
  not answer for a component reaches the wizard as `records_warning`, naming them. The tree is still built
  without those requirements — a failed read is not a failed scaffold, and making it one would turn a
  store's hiccup into a project nobody can create — but it is no longer built without anyone knowing;
- **the warning is only as good as the caller that reads the spec.** `records_warning` rides on
  `ScaffoldSpec`, which the plan and the scaffold both produce and the wizard draws; a caller that takes
  the tree and discards the spec — a script driving the same handlers — still gets the behaviour this
  phase started with: open, and silent;
- **`spawn_argument_gaps` still answers from the catalogue.** Its seam question is settled by the
  constructor's arity instead, which is why it did not grow the parameter — and that also means nothing
  checks a *record's* seam against a written `spawn`; the header's constructor is what would disagree;
- **the requirement's truth is checked where a read can reach it, and nowhere else.** Phase 17's sentence
  stands for `kconfig` — no read here can say whether `CONFIG_BT_NIMBLE_ENABLED=y` switches a stack on, and
  that is a compile's to check. The two **path** fields are now checked at the row
  (`every_requirement_the_catalogue_states_is_a_path_this_tree_has`): the seam's three headers exist in
  the two directories the include path reaches, each declares the class the seam names, and each
  `host_test_requires` root is a directory under `components/`. What remains unseen is agreement *below*
  the name: a header that still declares `ble::Host` but no longer what the unit holds it for is a
  compile's finding, and nothing here reads a `sdkconfig` symbol.

Move 3 — making the record authority *over* the row — remains unplanned, for the three reasons
`docs/graph-authoritative-scaffold-plan.md` gives.

## Phase 19 — a gap that names a file is repaired before the tree is refused

`createProject/BuildComposition` answers a tree that disagrees with its `composition.spire` with a
refusal: `phase: "composition"`, one sentence per file and line, `ok: false`. That is the right answer for
a person with an editor beside the terminal and a **dead end for everything else** — the one-shot
`--build-composition` process, a wizard's build button, a script in CI. An automated caller is told
exactly what is wrong and handed no way to act: `force: true` builds a tree nobody designed, which is the
opposite of a repair.

What made the repair possible was already in the tree and unread at this door. The leg that materializes
a tree stores the `ScaffoldSpec` it wrote from — its `fill_roots`, its `structural_files`, and the bytes
of every file it emitted — beside the composition anchor
(`composition_persist::store_scaffold_spec`, `:470`, read back by `load_scaffold_spec`, `:554`). That
record is a **permission model** before it is anything else: it is what says which files a fill could
have written, and therefore what a repair of a fill's work may write. The door for a compile's errors
(`RepairFromBuild`) is handed a spec by its caller because it has just scaffolded; this door is asked
about a tree that already exists, so the spec comes from the graph and the caller's copy is not
consulted at all (`scaffold_for_refill`, `coordinator.rs:9923`). Its two non-answers are told apart
because they are different facts: `Ok(None)` is a tree scaffolded before a spec was kept — or created by
hand — and `Err` is a record that exists and cannot be read. Neither is repaired, and neither is silent:
the first is an `info` line naming the tree, the second a `warn` naming the store error.

**The loop asks the gate again rather than checking anything of its own.** `settle_composition_gaps`
(`coordinator.rs:10025`) re-runs `verify_application_against` — the same `verify_application_against` the
caller was refused by (`:9531`) — after every round, so "did the round help?" is answered by the check that
refused, not by a second opinion that could disagree with it. It is **one helper for two doors**
(`composition_gate_with_refill`, `:10130`, and `handle_verify_application`, `:9627`), because a repair
measured by a different rule than the refusal that asked for it is a repair nobody can predict; what each
door owns is only its answer — a gate that opens the build or refuses, and a verdict beside `freshness`.
Extracting it also removed a staleness bug the two could have drifted into: the loop reads the tree through
that check and never through a remembered gap list, so the gaps in its answer are the tree's, whichever way
it ended. Four things bound it, and each stops before spending a call: `refill` refused for this call; a gap
set that yields no target; `maxRounds` (default 1, clamped to 3, the same structure the compile loop takes); and
**strict improvement** — a round that does not leave strictly fewer gaps is put back byte for byte
(`restore_originals`, `:9796`), the report's `rewritten` list has those paths removed so the two lists stay
disjoint, and the check is read **once more after the put-back**, because reporting the gaps of a state that
is no longer on disk would name lines that are not there. A round that wrote nothing ends the loop too: every
target was unreadable or answered unchanged, and the next round would put the same question to the same tree.

**The unit of the rewrite is the file, not the gap** (`composition_refill_plan`,
`generic_helpers.rs:1165`). A gap is a sentence that starts with its location
(`main/main.cpp:12 still declares … as a value-initialised bus handle`), and `gap_file` (`:1139`) reads
the first whitespace-separated token through `location_file` — so `path:line` and `path:line:col` both
answer `path` — then insists the answer **is a file in this tree** before it counts. That last condition
is what keeps a gap that merely *starts* with a word (`the composition was never written: …`) from being
read as naming a file called `the`. Two gaps in one file are one `RefillTarget` with two sentences,
because the write is whole-file: two targets for one path would be one answer overwriting the other.
Everything the plan cannot target is returned in `unrepaired` in the same call — never dropped, because a
gap that is neither targeted nor reported is the one failure this list exists to prevent — and its two
structures are different mistakes: a gap in a **locked** file (a `structural_file`, or anything under one) is
the scaffold's own wiring or a build config, and a refill that could rewrite those could break the build
it is repairing; a gap naming **no file at all** is `composition_gaps`'s "this tree is not that
composition" sentence, whose repair is a fill or a change to `composition.spire`.

**What the model is asked** (`composition_refill_prompt`, `generic_helpers.rs:1214`) is deliberately the
structure `compile_fix_prompt` already has, because the reported lines are already the whole request: the
gaps verbatim and numbered under a `File:` header, the design the file has to match
(`composition.spire`, read **once per round**, so one round means one design even when a person is editing
the file while it runs), and — only when the caller has a copy that **differs** from the file as it stands
— what the scaffold wrote there. That third block is not a second instruction and its words say so: the
scaffold wrote each constructor and the one `spawn` that calls it together, so its bytes are the wiring the
rest of the tree was built against, "shown so you can put that agreement back, not so you can restore the
file". A file the fill never touched teaches nothing twice, which is why the block is conditioned on a
difference rather than on the record's existence.

**The write is the fill's write.** Every answer goes through
`idf_projects::prepare_filled_source` (`:7094`) — the same call the fill's step executor makes — so a
refill cannot write what a fill could not have: the scaffold's `spawn` order restored, a placeholder it
left replaced. Three answers are refused rather than written (`refill_composition_gaps`,
`coordinator.rs:9832`): a proposal that does not parse (`llm_rewrite` already spent its one retry with the
syntax error quoted back), an answer **identical** to the file as it stands (writing it would count as a
rewrite and the round's verdict would be read off a write that changed nothing), and a read or write that
failed. Each refusal is a `{ path, reason }` on the wire, so a caller is told which file the model failed
on and why, rather than being told only that the tree still has gaps.

**Every exit carries the same report** (`CompositionRefill`, `coordinator.rs:1380`): `rounds`,
`gapsBefore`, `gapsAfter`, `rewritten` (written and left in place), `reverted` (written and put back),
`refused`, `unrepaired`. `answer` returns `None` while `rounds == 0`, so a repair that never ran is an
**absent field** rather than a report of a repair that wrote nothing — the two are the same JSON
otherwise and they are different facts. `attach` builds the field once for the two exits that carry a
refusal — the verify door's answer (`:9641`) and the gate's (`:10175`) — while an opened build carries
`answer`'s field, absent when no round ran (`:10139`, `:10167`); a door that reports its own repair two ways
is a door whose report cannot be trusted. The manifest refusal splices that same field into its own answer
(`:10256`), because a caller reading it is still looking at a tree a model may have rewritten.
`unrepaired` is a set: a gap that survives a round is reported in every round it survived, and a reader
asking "what is left for me?" wants it once. `rewritten` is one too (`note_rewritten`, `:1437`): a second
round on the same file is the same file **changed**, and a path repeated per round would make a caller
count rounds rather than files.

**The check grew the same repair, and that is what gives the wizard one.** `createProject/VerifyApplication`
(`handle_verify_application`, `:9627`) is the leg the sheet already calls between the fill and the build, and
it is the leg that knows *which file* is wrong — so it runs the shared rounds when the request says
`refill: true`. **Off by default there, on by default at the build door**, and the asymmetry is the
argument: a build's promise is a built application, so repairing is what it is *for*; a check that writes
without being asked is one whose answer a caller can no longer compare against the tree it just named. The
gaps it answers with are the tree's **after** the rounds, so `ok` stays the tree's verdict rather than the
repair's — and `freshness`, the other half of that answer, is untouched by any of it.

**The command line gained the knob, and that was the one thing missing on the side with no other
caller.** `--no-refill` (`main.rs`) joins `--force`, `--no-repair`, `--no-settle` and `--rounds`, and
`docs/end-to-end-workflow.md` §6.6 lists it. It matters more here than it would elsewhere: a refill is a
model writing inside a door the caller asked to *build*, and the one-shot process is exactly the caller
that may want the refusal without the spend. It is on by default for the reason the door exists at all —
the ordinary answer is the whole pipeline — and off by one flag, which the parser test pins beside the
defaults (`one_shot_tests::the_flags_become_the_requests_params`).

**What it cost.** Both doors can now spend a model turn on a call that used to be pure verification, which
is why every bound above is a *stop* rather than a budget: no target, no permission, no round left, or no
improvement all end in the answer the caller would have got before, with `refill` saying what was tried. No
rendered tree moved: a refill writes only into a tree that already disagrees with its design and only into
the files its own scaffold left open, and the scaffold, the composition anchor and the stored spec are
untouched by this phase.

**The wizard reads it now, and that closed the gap the last draft of this phase named.** The sheet never
calls `createProject/BuildComposition` — its tail is scaffold → fill → check → settle → build, with the fill
and the toolchain its own — so the field it decodes had to come from the leg it *does* call.
`SpireBridge.verifyComposition` therefore sends `refill: true` and `maxRounds: 2`, and decodes a
`CompositionRefill` (`ui/swift/Sources/SpireUI/Models/CompositionRefill.swift`); `ApplicationAuthoring.run`
names every file the core rewrote (`Repaired main/main.cpp: 1 file repaired: 2 gaps → 1`) and every one it
put back, and a run that still stops on gaps goes through `unfinishedComposition`
(`ApplicationAuthoring.swift`) so its message says a repair was tried and what it left, rather than telling a
person to fix something nothing attempted. **Two rounds rather than the default one**, because this is the
only call the sheet makes: a round's remaining gap is visible only to the next check, so the second pass is
the one a person would otherwise finish by hand — the same "twice at most" its build loop takes, and kept
only when the gaps strictly fall, so the budget is spent on a tree the first round moved. A report that fails
to decode is not a failed check: the gaps are the answer, and the run keeps them.

Tests written for it, each with the failure it exists to catch:

| Test | What it pins |
| --- | --- |
| `a_composition_gap_is_a_rewrite_of_the_file_it_names` (`generic_helpers.rs:1866`) | the plan's grain: two gaps in `main/main.cpp` are **one** target carrying both sentences in the order the check reported them, and nothing is `unrepaired` |
| `a_gap_that_names_a_column_still_names_its_file` (`:1900`) | `path:line:col` answers `path` — the column is not read as the location, the same reading `group_diagnostics` does for a compiler's own output |
| `a_gap_in_a_locked_file_is_reported_rather_than_rewritten` (`:1918`) | both refusals of the permission model: a `structural_file` is not a target, and a file outside every `fill_root` is not one either — and in both cases the gap is `unrepaired`, not dropped |
| `a_composition_gap_that_names_no_file_is_not_a_rewrite` (`:1951`) | the two sentences that name a whole tree ("was never written", "uses no `spire::Actor`") yield no target and both come back verbatim; the `the` they start with is not read as a path |
| `the_refill_prompt_carries_the_gaps_the_design_and_the_scaffolds_copy` (`:1977`) | the prompt's four sections, and its **absences**: with no design and no differing scaffold copy neither block appears, so the prompt claims nothing about files it was not given |
| `a_refill_report_is_absent_until_a_round_runs` (`coordinator.rs:12539`) | the field is absent at `rounds == 0`, carries the seven keys once a round ran, deduplicates `unrepaired`, and rides on a `phase: "composition"` refusal through `attach` |
| `a_gap_that_names_a_file_is_repaired_and_the_gate_opens` (integration, `composition_refill_tool_tests.rs:235`) | the whole leg through the real coordinator, `LlmActor`, tree-sitter gate and memory graph: a real `examples::PM25_METER` scaffold with one `spawn`'s peers swapped, composition and scaffold stored, `repair: false`/`settle: false` so the only model turn is the refill's — the gate opens (`phase: "build"`), no gap starts with `main/main.cpp:`, the file is byte-identical to the model's answer after `prepare_filled_source`, `refill` reports `rounds: 1, gapsBefore: 1, gapsAfter: 0, rewritten: ["main/main.cpp"]` with `reverted`/`refused`/`unrepaired` empty, and the recorded HTTP body is **one** request carrying `File: main/main.cpp`, the gap's own sentence and the scaffold's copy |
| `a_gap_is_not_repaired_when_no_scaffold_is_stored` (integration, `:360`) | the other permission answer: the same broken tree with a composition and **no** `ScaffoldSpec` is refused (`phase: "composition"`, the one `main/main.cpp:` gap), carries **no** `refill` key at all, and the file is left byte for byte |
| `a_round_that_does_not_clear_the_gap_is_put_back` (integration, `:447`) | **the revert, end to end**: a tree whose gap is a bus handle `board.hpp` never opens — the one structure `prepare_filled_source` has no answer for — is answered with the same seam under a renamed handle. The file changes, the count does not, so the bytes are put back (`reverted: ["main/main.cpp"]`, `rewritten: []`, `gapsBefore`/`gapsAfter` both 1), the refusal stands, and its gap names `i2c_bus` — the handle that is back on disk, not the one the model wrote |
| `a_second_round_repairs_what_the_first_left` (integration, `:550`) | **`maxRounds: 2`, measured**: two independent mistakes in one file (the swapped peers and the unopened seam), a first answer that clears only the first, a second that clears the rest — `rounds: 2`, `gapsBefore: 2`, `gapsAfter: 0`, `rewritten` naming the file **once**, the gate opening (`phase: "build"`), and the two recorded turns proving the second prompt carries the seam and **not** the gap the first round already settled |
| `the_check_repairs_a_named_file_when_it_is_asked_to` (integration, `:652`) | the verify door's new knob: `refill: true` repairs the gap and answers `ok: true`, `gaps: []`, `freshness` untouched, the file back to the design's wiring, and `refill` reporting the round |
| `the_check_writes_nothing_when_it_is_not_asked` (integration, `:715`) | the default that keeps the check a check: the same tree and a model scripted to repair it, with no `refill` in the request — the gap comes back, the file is byte-identical, and there is **no** `refill` key |
| `theCheckRepairsANamedFileAndTheSheetSaysSo` (`ui/swift`, `ApplicationAuthoringTests.swift`) | the wizard's half, through a scripted `UIBackend`: the request carries `refill: true`, `maxRounds: 2` and the project's name, the log names `Repaired main/main.cpp: …`, and the stop message names the remaining gap **and** the repair it survived |
| `aGapWithNoRefillCarriesNoClaim` (`ui/swift`, same file) | the two wordings of that message, one argument apart: no refill means no claim that Spire tried, and a round that wrote and put back says `no file changed: 1 gap → 1, 1 put back` |

Gates at Phase 19:

| Gate | Result |
| --- | --- |
| `cargo test -p spire-esp32 --lib` | 764 passed, 0 failed, 7 ignored |
| `cargo test -p spire-esp32` (every target) | 31 test results plus doc-tests: 992 passed, 0 failed, `EXIT 0` |
| `cargo test -p spire-esp32 --test composition_refill_tool_tests` | 6 passed, 0 failed, in 4.1s — the two round verdicts and the verify knob run beside the originals, and the leg still includes the CMake the scaffold's own host tests need, so it is measured rather than mocked |
| `cargo test -p spire-esp32 --bin spire-esp32` | 4 passed, 0 failed — `--no-refill` beside the door's other flags |
| `cargo clippy -p spire-esp32 --lib --bin spire-esp32` | 16 lints plus the crate's summary: none in `generic_helpers.rs`, and in `coordinator.rs` only the three long-standing ones at `:443`, `:2805`, `:3784` — none on this phase's lines; the binary itself silent |
| `rustfmt --edition 2021 --check` on `coordinator.rs`, `generic_helpers.rs`, `main.rs` and the new test | clean, run per file — the same discipline as Phases 16–18 |
| `swift build` / `swift test` in `ui/swift` | builds clean, and the suite is 165 tests in 10 suites with 0 failures — the two new ones included |
| rendered trees, goldens | untouched: no scaffold output and no golden changed |

**What is still not true, said as plainly as Phases 16–18 said their own.** Three things, none hidden by
this phase:

- **a gap in a locked file stays a person's.** `main/main.cpp` becomes a `structural_file` once the
  scaffold finished it (`main_is_locked_only_when_the_scaffold_finished_it`), so a wiring gap reported
  against it is `unrepaired` by design. The honest question that leaves is whether that lock is too
  coarse; this phase answers "not yet", because loosening it changes what a *fill* may write — and
  `docs/composition-refill-locked-file-plan.md` is the phase that answers it properly, on the one file
  whose lock is a fill's rule and not a repair's;
- **a tree scaffolded before the spec was stored is never repaired.** No record means no permission model,
  so the refusal is what such a tree gets — the same behaviour the door had before this phase, said in an
  `info` line and by an absent `refill`. Backfilling a spec from the tree alone is not possible (the fill
  has overwritten the bytes the record would hold), so this is a boundary rather than a bug;
- **the build door's refill is still not on the wizard's path.** The sheet never calls
  `createProject/BuildComposition` at all — its build leg is `createProject/Build` plus `RepairFromBuild`,
  which is why the compile-and-fix loop is where its toolchain repairs happen — so a *build-door* refill
  reaches the CLI and API callers, not the wizard. That is the structure of the same choice (each caller keeps
  the loop it already owns) rather than a gap left unmeasured: the round verdicts, the revert and
  `maxRounds: 2` are all driven end to end above, and the sheet asks the *check* for that second round
  rather than routing its build through the gate.

## Phase 20 — the refill's permission is the refill's, not the fill's

Phase 19's "what is still not true" list named this wall itself: `main/main.cpp` becomes a
`structural_file` the moment the scaffold finishes it
(`main_is_locked_only_when_the_scaffold_finished_it`, `idf_projects.rs:14411`), so a wiring gap reported
against it came back `unrepaired` — and every refill test was written on a tree the scaffold had **not**
finished (`stub` drivers keep `main/main.cpp` the fill's, `idf_projects.rs:742`, `:14430`), so Phase 19
measured only the half of the population where a fill could already write the file. The other half is the
tree a person ships.

The lock is a **fill's** rule, and the reason it exists is a fill: the SEN66 run's namespace rename, its
`&&` and its swapped arguments all begin with a write to `main.cpp`, and a model re-deriving wiring it was
handed is the failure the lock prevents. A refill is the other authority — the tree is finished, and a
*later* fact (a component's constructor gained a parameter, a person edited `composition.spire`) made it
disagree with its design — so it was inheriting a rule that refuses the one file a wiring gap can be
written in. Phase 20 gives it that file and nothing else.

**What landed.**

- **The predicate is a structure, not a field** (`generic_helpers::transcribed_source`, `:1181`): a structural
  C++ source **directly inside** a fill root, so `main/main.cpp` in an IDF application. No new
  `ScaffoldSpec` field and no wire change, which is what keeps a tree scaffolded before this phase
  repairable — its stored spec is read by the same rule. The halves are load-bearing rather than
  defensive: *a source, not a header* keeps `main/board.hpp` (the declaration `spawn_argument_gaps` holds
  the call site to) locked, since an answer free to write it could move the target instead of the call;
  *directly inside* keeps `components/messages/src/messages_compile_check.cpp` and
  `components/messages/test/messages_test.cpp` locked — both structural `.cpp` under `components/`, and
  neither is wiring a gap could name. `ramen` needs no case: `main_wiring_complete` never locks a chain's
  file, so its `main.cpp` was already the fill's and keeps being repaired (`:739`–`:741`);
- **the guard the normalizer does not carry** (`idf_projects::protected_wiring` / `wiring_removed`,
  `:7449`, `:7473`): an answer to the entry point is compared, as two sets, against the file **as it
  stands** — every `scheduler.spawn<…>` template argument and every `board::open_<id>()` token must
  survive. `prepare_filled_source` restores a `spawn`'s arguments and a bus's `{}` placeholder, but a
  rewrite that *deletes* a `spawn` or *substitutes* an opener parses, compiles and starts with a unit
  missing or a device read twice, and nothing between the answer and the build would have said so. A
  mismatch is `refused` on the same list as a rewrite that did not parse, and the file is not written. It
  is a set and not a line on purpose — what a repair legitimately does is change the arguments on a line,
  and per-line agreement would refuse the only write it was asked for — and it is one-directional, so a
  unit the answer *adds* is nobody's refusal;
- **both legs still write as a fill would** (`coordinator.rs:9917`, beside the `prepare_filled_source`
  call): the normalizer runs first, the guard second, the write third. Nothing about the round, the report
  or the wire changed.

Tests written for it, each with the failure it exists to catch:

| Test | What it pins |
| --- | --- |
| `the_refill_unlocks_the_scaffolds_source_and_nothing_else` (`generic_helpers.rs:1977`) | one call over a tree carrying every locked file the scaffold writes: `main/main.cpp` is the only target, and `main/board.hpp`, `main/CMakeLists.txt`, `components/sampler/CMakeLists.txt`, both `components/messages` `.cpp` files and `composition.spire` all come back `unrepaired` in the check's own order — plus the predicate's edges (a deeper path, a header, an empty `fill_roots`) |
| `a_gap_in_a_locked_file_is_reported_rather_than_rewritten` (`:2061`) | the half the exception does **not** reach, re-subjected to `main/board.hpp`: a structural header under a fill root is still not a target, and its gap is not swallowed |
| `a_refill_may_change_arguments_but_not_the_scaffolds_wiring` (`idf_projects.rs:14904`) | the guard's grain: swapped peers, renamed handles and a template list wrapped over two lines are silent; a deleted `spawn`, a substituted opener and an added unit are told apart; a file with no wiring is never a subject |
| `a_finished_tree_repairs_the_source_the_lock_kept_from_the_fill` (integration, `composition_refill_tool_tests.rs:540`) | **the phase**, end to end through the real coordinator, `LlmActor`, tree-sitter gate and memory graph: the locked fixture (`source: existing` drivers plus the board report that closes the shared I²C bus, `idf_projects.rs:14438`–`14491`) with one `spawn`'s peers swapped — `structural_files` really does carry `main/main.cpp`, the round rewrites it, the gate opens (`phase: "build"`), the file is the model's answer after the normalizer, and the recorded turn is one request carrying `File: main/main.cpp` and the scaffold's copy |
| `a_round_that_drops_a_spawn_is_refused_and_the_file_left_alone` (integration, `:623`) | the guard as enforcement rather than advice: an answer that removes the `spawn` it could not repair parses, so the syntax gate passes it — `refused` names `main/main.cpp` and the missing `scheduler.spawn<messages::…>`, `rewritten` and `reverted` are empty, the gap stands, and the file is byte-identical |
| `a_round_that_moves_the_boards_opener_is_refused_and_the_file_left_alone` (integration, `:700`) | the guard's other set: an answer that points one handle at the other's `board::open_<id>()` is refused the same way, with the replaced opener named |

The header half is pinned at the predicate rather than through a door, and that is a finding: **no check
emits a gap that names a header** — `spawn_argument_gaps` reports the call site, `unopened_bus_seams`
reports `main.cpp`, and the board report's problems are not composition gaps — so a door-level test of it
would have to fabricate a gap list the running check cannot produce.

Gates at Phase 20:

| Gate | Result |
| --- | --- |
| `cargo test -p spire-esp32 --lib` | 766 passed, 0 failed, 7 ignored — Phase 19's 764 plus the two new unit tests |
| `cargo test -p spire-esp32` (every target) | 31 test results plus doc-tests: 997 passed, 0 failed, 21 ignored, `EXIT 0` — Phase 19's 992 plus this phase's five (two unit, three integration) |
| `cargo test -p spire-esp32 --test composition_refill_tool_tests` | 9 passed, 0 failed, in 9.7s — Phase 19's six plus three, and the locked fixture is a real scaffold, `CMake` and all |
| `cargo test -p spire-esp32 --bin spire-esp32` | 4 passed, 0 failed — unchanged |
| `cargo clippy -p spire-esp32 --all-targets` | `EXIT 0`. The sixteen lib lints are all pre-existing; searching the log by this phase's file and line ranges returns exactly one hit, and it was this phase's own — a `&[gap.clone()]` in a unit test, replaced with `std::slice::from_ref` rather than tolerated |
| `rustfmt --edition 2021 --check` | clean on every line this phase wrote, in all three files and the test. The six hunks still reported in `idf_projects.rs` (`:7354`, `:7576`, `:14597`, `:14606`, `:14823`, `:14860`) were already there at Phase 19's commit and are untouched — checked by running `rustfmt --check` on `git show HEAD:`'s copy of the file, which reports the same hunks at its own line numbers |
| `swift build` / `swift test` in `ui/swift` | not run, and that is the claim rather than an omission: no Swift file changed, because the request, the `refill` report and the sheet's log line are unchanged |
| rendered trees, goldens | untouched: no scaffold output and no golden changed, because no scaffold changed |

**What is still not true, and one thing that no longer is.** Phase 19's first item — "a gap in a locked file
stays a person's" — is answered for the one file it could be: a gap in the scaffold's own source is repaired
in a finished tree, while a gap in anything else the scaffold wrote (its header, its manifests, its compile
check, the composition) is still a person's, and `unrepaired` says so. Two boundaries remain, untouched by
this phase:

- **a tree scaffolded before the spec was stored is never repaired.** No record means no permission model,
  and the exception does not change that: `transcribed_source` reads the *spec's* `fill_roots`, so a tree
  with no stored spec still has nothing that says what a model may write;
- **the build door's refill is still not on the wizard's path.** Its build leg is `createProject/Build` plus
  `RepairFromBuild`, and its repair rounds reach the door through `createProject/VerifyApplication` (§6.1),
  which runs the same helper — the structure of the same choice (each caller keeps the loop it already owns)
  rather than a gap left unmeasured: the round verdicts, the revert and `maxRounds: 2` are driven end to
  end.

One consequence belongs beside the win: the guard makes the *write* safe, not the *strategy*. A refill into
a finished tree is still a whole-file rewrite by a model, and this phase's answer to that is the one Phase
19's rounds already gave — a round is kept only if the gaps strictly fall — plus, for the file the
exception reaches, a comparison against the wiring the answer may not take away.

## Phase 21 — a capability name is a line in a file a person can open

Phase 20 closed a wall a **refill** hit. This closes the one a **person** hits with a board that is
correct. The vocabulary's own file draws the rule (`capabilities.yaml:11`–`13`): *"Open on vocabulary. A
new name under a category is legal … adding a capability is appending a line here, never a change to the
loader."* The loader, though, was `include_str!`, so appending that line meant a checkout, a rebuild and a
release — and the only sentence a person was handed, `component_spec.rs:398`, named
`schema/capabilities.yaml`, **a path ADR 0001 removed**. A board with a BMP280 and
`roles: [sensing.pressure]` was refused with a remedy that does not exist.

The fork is taken additively, and that asymmetry is the whole design. Embedded stays the **floor**: a file
a person writes can add a name, an `enum[...]` option or a category, and can never retype, remove or narrow
anything the binary validates against. So the module's original reason — *"the file and the loader can
never be different versions"* (`capability_vocabulary.rs:14`–`15`) — is **narrowed rather than deleted**: a
file written against an older release can only ask for more than the running binary knows, never for less,
and a grammar that could be weakened from outside would make every "strict on structure" guarantee local to the
machine it was checked on. The split is therefore *a new **name** is a person's line; a new **structure** is
still a rebuild*.

**What landed.**

- **the shared half, first and separately** — `spire-core`'s `merged` / `install` and the `RwLock`-guarded
  tree behind them (private `vocabulary()`, the embedded `OnceLock` beneath it); that repository's commit
  `594fe85`, recorded in its `docs/app-model-roadmap.md` under **Phase 3 progress (landed & verified) — the
  vocabulary takes a runtime overlay**. It had to be first: this repo depends on `spire-core` by path, so a
  call to `install` compiles only against the newer core. Both apps' `capability_vocabulary.rs` shims glob
  re-export it (`pub use spire_core::app_model::capability_vocabulary::*`) and gained the functions for
  free — which is also why `spire-code`'s shim needed no edit at all;
- **`capability_overlay.rs` (new)** — *where* the file is, and what a bad one does. `vocabulary_file()` is
  `$SPIRE_VOCABULARY_FILE` when set, else `capabilities.yaml` in the config directory, the one `boards/`,
  `chips/` and `platforms/` already live in; `file_from_override` is that precedence as a **pure** function,
  so the rule is testable without touching a process-global, and a blank variable is **unset** rather than a
  path named `""` (the reading `Platform::default_platform_dir` gives its own). A *file* override rather
  than a store *directory*, which is where the boards/chips precedent stops applying: the overlay is one
  grammar layered over another, not a set of independent entries that could be resolved one by one;
- **`read` keeps absent and unreadable apart** (`:68`) — `None` for `NotFound`, `Err` for anything else —
  which is the distinction `Platform::load_registry` already draws, for the same reason: *"I have no
  additions"* and *"I could not read my additions"* must not become one silence, so a directory or a
  permission bit where the file belongs is loud instead of passing for "no overlay";
- **`Overlay` is the answer as a value** (`:50`) — `Absent` / `Installed` / `Refused(Vec<String>)`, with an
  `Err` for unreadable — so the call sites report rather than decide. `install_at` makes **absent restore
  the floor** by installing an empty document, because the file is one a person may *delete*: "gone" has to
  mean "gone" rather than "last time's names", and without that a removed overlay would survive in the
  `RwLock` until the process exited;
- **`install_and_report` is the single entry point** (`:101`) — install, then log at `debug`/`info`/`warn`
  with the path and the refused entries named — so the startup phase, the FFI and `platforms/reload` cannot
  disagree about which file is read or what a refusal means, and a refusal is never fatal: startup must not
  fail over a file a person may fix;
- **three call sites, one behaviour.** `VocabularyInstallPhase` (`startup_phases.rs:422`) is registered
  **first** in `parallel_init` (`:2748`), which is load-bearing rather than tidy — `PhaseGroup` awaits its
  sub-phases in order, so this precedes `PlatformBootstrapPhase`, and the seeder reads the vocabulary to sort
  a board's names into known and unknown. It needs the graph for nothing and publishes at `10.0`, between
  `GraphInitPhase`'s `5.0` and `EmbedderInitPhase`'s `15.0`. The **FFI** installs it in `build_app_state`
  (`ffi.rs:372`) before it seeds the platform graph, because that path never sends
  `SystemMessage::Initialize` and so never runs a phase at all. `platforms/reload` (`platform_tools.rs:141`)
  installs **before** `seed_platforms` in the same call, which is what makes the live case one sentence:
  add the name, reload, and the board that needs it seeds — a restart is not part of adding a name;
- **the reload reply stays additive** — a `vocabulary` key appears only when there is something to say
  (`"installed"`, `{refused: […]}` or `{error: …}`), so an install with no overlay answers exactly as it did
  before, and the tool description says what the new key means instead of leaving it to be discovered;
- **the sentences that sent a person to the repository now name the file they can edit**:
  `component_spec.rs:398`'s refusal, `component_rows.rs`, `examples/backfill_component_specs.rs`'s module
  doc, and the three docs that promised this phase — `docs/in-app-board-authoring.md` §"The one
  architectural decision", which called it *"the fork in the road"*, `docs/in-app-application-authoring.md`'s
  MVP/later list, and `docs/composition-format.md`'s `roles` paragraph.

One thing the plan got wrong, recorded because the correction is the interesting half: it claimed *"one
registration covers both binaries, because the CLI drives the same state machine (`main.rs:719`)"*. The CLI
does. The **FFI** does not — it never sends `SystemMessage::Initialize` (`ffi.rs:377`, `:438`), so no phase
runs on that path at all, and a Swift app would have started with the embedded floor and no overlay while
the CLI had the person's names. It installs in `build_app_state` instead, before it seeds the platform
graph, which is the same ordering claim made at the seam that actually exists rather than one phase earlier
than it.

Tests written for it, each with the failure it exists to catch — the phase's failure modes are all *quiet*: a
merge that drops a line still parses, an overlay that is never installed still compiles, and a reload that
forgets the overlay still answers, from the grammar, with last run's names missing.

| Test | What it pins |
| --- | --- |
| `the_overlay_is_named_in_the_config_directory_unless_a_file_says_otherwise` (`capability_overlay.rs:136`) | the precedence on the pure function: unset, blank and set — no process environment touched |
| `the_overlay_is_read_from_the_file_a_person_edits` (`:157`) | the read, and the difference that matters: absent is `None`, a **directory** where the file belongs is `Err`. Nothing here installs, which is why the two `install` tests are a test binary of their own |
| `a_board_that_needs_a_new_capability_is_refused_and_then_accepted` (integration, `tests/capability_overlay_tests.rs:79`) | **the phase, through the door a person uses.** `platform/validate` refuses the BMP280 board with `bmp280 (role sensing.pressure)` named — and the echoed catalogue does not offer the name the validator just refused, which is what a second grammar would look like from outside; then, after the overlay is written and installed, the board is accepted, the seeder's own `preview.devices[].roles` carries the role, and the catalogue offers it. **Refused first**, so a grammar that already had the name cannot satisfy the middle step alone. Third leg: `unit: psi` is refused with the options named — a name a person added is checked as strictly as `media.display.interface` |
| `a_reload_picks_up_a_name_added_while_the_app_was_running` (integration, `platform_reload_tests.rs:247`) | the live half, on the handler the tool is: with the overlay **absent** the reply carries no `vocabulary` key and a profile seeded from a `sensing.pressure` board knows no `pressure`; the file is then written and `platforms/reload` answers `vocabulary: "installed"`, with the profile coming back carrying `sensing.pressure` |

The two `install` tests are integration tests rather than unit tests beside the module, and that is measured
rather than preferred: `install` writes a process-global and the lib's unit tests share one process, so a
test binary of its own is the remedy — the repository's own precedent (`tests/docs_examples.rs:28`–`31`
serializes its example over `$SPIRE_CONFIG_DIR` for the same reason), and the reason the module's own unit
test above is written against the **pure** read instead of against an install.

Gates at Phase 21:

| Gate | Result |
| --- | --- |
| `cargo test -p spire-esp32 --lib` | 768 passed, 0 failed, 7 ignored — Phase 20's 766 plus this phase's two unit tests |
| `cargo test -p spire-esp32` (every target) | 32 test results plus doc-tests: 1001 passed, 0 failed, 21 ignored, `EXIT 0` — Phase 20's 997 plus this phase's four (two unit, two integration) |
| `cargo test -p spire-esp32 --test platform_reload_tests --test capability_overlay_tests` | 3 and 1 passed, 0 failed — Phase 20's two reload tests plus this phase's third, and the new target |
| `cargo test -p spire-esp32 --bin spire-esp32` | 4 passed, 0 failed — unchanged |
| `cargo clippy -p spire-esp32 --all-targets` | `EXIT 0`. Not one of the warnings names a file this phase wrote: the lib's sixteen are all pre-existing (five *doc list item overindented* in `idf_projects.rs` alone), and `platform_reload_tests` gains a third `await_holding_lock` at `:248` — the same deliberate structure as `:65` and `:144` beside it, because the fixture's stores are process-global and the lock is held across the awaits on purpose |
| `rustfmt --edition 2021 --check` | clean on every file this phase wrote or touched. `startup_phases.rs` still reports **nine** hunks, and `git show HEAD:`'s copy reports the same nine — none is this phase's, and `:431` (this phase's line) is not among them |
| `cargo check --all-targets` in `spire-code` | `EXIT 0`, unchanged: the shim inherits `install`, and the *call* is a named follow-up rather than a silent no-op claimed here |
| `cargo check --all-targets` in `spire-core` | `EXIT 0` — the shared half's own gates are in that repository's record |
| `swift build` / `swift test` in `ui/swift` | not run, and that is the claim rather than an omission: the `capabilities/vocabulary` envelope is unchanged (`{ categories: [{ category, capabilities }] }`), so the picker shows an added name with no Swift change, and no Swift file was touched |
| rendered trees, goldens | untouched: no scaffold output and no golden changed, because no scaffold changed |

**What is still not true.** Four boundaries, and the first is the one the phase's own asymmetry creates:

- **a new *structure* is still a rebuild.** The overlay may add a name, widen an `enum[...]`, add a category; a
  board whose camera reports `ports` as a string is asking to change the grammar, and that is refused rather
  than merged. Stated plainly because the temptation is to read "runtime vocabulary" as "the file is the
  schema" — it is not, and it cannot become one without losing the guarantee that a structure checked here is
  checked everywhere;
- **`spire-code`'s call was a phase of its own, and has since landed.** The capability is shared and `install`
  is inherited, but the config dir is per app, so at the close of this phase `spire-code` still shipped the
  floor only — a one-line phase, named here rather than quietly implied by the shim. It now installs its own
  overlay, in a `VocabularyInstallPhase` and in the FFI's own boot (`spire-code` `12af321`). What did not
  change is the structure of the answer: one grammar, two products, each reading the file in its own config
  directory, so a name added for a board in one is not in force in the other until it is written there too;
- **nothing writes the overlay but a person.** A `platform/`-scoped write confined to the config dir is the
  board authoring note's own item 5 and a **different authority** from this one: an agent that could append
  to the grammar could also invent a capability and then satisfy itself. The refusal naming a file a person
  can open is the MVP;
- **no copy is seeded into the config dir**, on purpose: a seeded copy is a second grammar — the drift
  `Platform::default_platform_dir` names — and it is the copy that conflicts with every upgrade. An additive
  file holds only what a person added, so an upgrade can never be at odds with its contents.

One consequence belongs beside the win: the vocabulary is now **two trees that must be read as one**, so
"which names exist" depends on a file outside the binary — and that is exactly why the merge is
one-directional and all-or-nothing. A grammar that could be narrowed from outside would not be one grammar,
and a grammar that could be half-installed would make "my capability is refused" depend on which *other*
line a person got wrong first.

The claim, now that it lands: **a capability name is a line in a file a person can open, and the only thing
a rebuild is still needed for is a structure.**

## Phase 22 — a stale requirement is reconciled, not left standing

Phase 17 made the three build requirements (`kconfig`, `seam`, `host_test_requires`) the **catalogue's** to state, with `component_rows::state_requirements_on` as the projection into a record. The projection was applied where a spec was *minted* — `spec_from_row`, and `implied_component_spec`'s no-copy fallback — and nowhere a spec was *read*: `implied_component_spec` returned a copy exactly as it sat on disk, `idf_add_component` stored the fields the caller stated, and `backfill_from_rows` answered `Kept` to any stored spec. So a record seeded before the three fields existed — or one whose copy an older write had re-rendered from a stale record — kept a graph spec the build disagreed with, and the audit's `catalogue_disagreements` reported it as a finding the doors that write records never touched.

Three doors now state the catalogue's three fields, and one reconciles what is already stored:

- **`idf_add_component`** (`build_manager.rs:2514`) applies `state_requirements_on` to the spec it builds, before `validate`, so a component added under a name the catalogue describes arrives stating what its build needs — exactly as a backfill and a fill do. A name the table does not describe is left exactly as stated.
- **`implied_component_spec`** (`component_persist.rs:549`) applies it to a copy that is read, as it already did to a minted spec. The copy is the author's record of everything *but* the requirement, so a copy that lost the three fields can no longer seed a record the build disagrees with. **The read is still a projection**: the person's bytes on disk are untouched, which is the line Phase 16 drew around prose the author wrote.
- **`backfill_from_rows`** (`:736`) is the door that heals a store already seeded. A stored spec is compared with `state_requirements_on` applied to a clone; where the two differ, the correction is handed to `component_provenance::repair_component`, whose `RepairKind::Requirements` branch is the factual correction the repair already owns — it re-states the requirements, re-decides through the preserved door and re-renders the copy, behind its own guards. A spec the catalogue agrees with, or one it does not describe, is untouched and still `Kept`.

`BackfillVerdict::Reconciled` (`:646`) is the new outcome, and the report (`backfill_answer`) gains a `"reconciled"` count beside `written`. A `RepairVerdict::Refused`, or a store that would not take the correction, is reported `Refused` with the repair's own words, so a reconcile that did not land never reads as a cleared finding.

The Swift side is prose only: `ComponentStatus.swift`'s audit doc and the legend in `Controls.swift` now name the three requirements, and `ComponentDetailView.swift`'s repair help says that a finding there is cleared by Repair record, not by Write.

Tests:

| Test | What it pins |
| --- | --- |
| `every_shipped_component_spec_states_the_catalogues_requirements` (`component_spec_tests.rs:384`) | `state_requirements_on` is a fixed point of every shipped `SPIRE.component.yaml` — a write that re-rendered a stale record over a copy is caught by comparison rather than by eye |
| `an_implied_spec_restates_the_requirements_a_copy_dropped` (`:433`) | a copy stripped of the three fields arrives at a first edit carrying the catalogue's own requirements, and the copy on disk is unchanged |
| `a_stale_requirement_is_reconciled_not_left_standing` (`component_backfill_tool_tests.rs:382`) | a store seeded without them: backfill answers `reconciled: 1`, the graph and the copy both state the three fields, and `idf_component_audit` reports no problems afterwards |

Gates at Phase 22 (the full suite was measured on the tree that also carries Phase 23, whose files are disjoint from these):

| Gate | Result |
| --- | --- |
| `cargo test -p spire-esp32 --all-targets` | 40 test-result lines: 1013 passed, 0 failed, 21 ignored, `EXIT 0` |
| `cargo test -p spire-esp32 --test component_spec_tests` | 6 passed, 0 failed |
| `cargo test -p spire-esp32 --test component_backfill_tool_tests` | 7 passed, 0 failed |
| `cargo clippy -p spire-esp32 --all-targets` | `EXIT 0`; `build_manager.rs`'s three warnings are lines 122, 3999 and 4078 — none in the lines added at `:2509`–`2517` |
| `rustfmt --edition 2021 --check` on the four touched Rust files | clean |
| `swift build` in `ui/swift` | `Build complete!` (prose-only Swift edits) |

**What is still not true.** Reconciliation walks the catalogue's rows, so a component the catalogue does not describe is left exactly as its record states — there is no second authority to reconcile it against. And a stale stored spec is reconciled when `idf_component_backfill` runs; until that door is opened the audit still reports it, because nothing rewrites a store behind a read.

## Phase 23 — a project can be deleted, and its store let go

The welcome list could only *forget* a project: the X edited `~/.spire/<app>/recent-projects.json` and left every record where it was. There was no door to remove a project from Spire, and no door to let go of the store an open project holds.

**Amended by Phase 24.** The `files` split is gone: deleting is one step that removes the project directory (graph and files together), and the affordance moved off the welcome screen to the project's own chrome. `project/delete` now answers `{ deleted, root, removed }` and `delete_targets(root)` takes no `files` flag. What still holds: the shared-store guards, the `Release`-before-remove ordering, and the resolve-then-recheck guard.

Two RPCs beside `project/open`:

- `project/delete { root }` — removes the project's footprint. Removing the project directory takes its `<root>/.spire` SeleneDB store, its logs and snapshots together with the source tree. Reply: `{ deleted, root, removed[] }`. *(Phase 23 shipped this as `project/delete { root, files }` — `files` defaulted to `false`, metadata only, and the reply carried `files`; Phase 24 dropped the flag.)*
- `project/close` — releases the project graph's store handle and clears the shared project root and analysis. Reply: `{ closed, wasOpen }`.

**Why deleting a directory is the complete prune.** Every project-owned record is in the one per-project store `project/open` initialises (`<root>/.spire/data`): the Project node, file and build nodes, BuildSystem/BuildTarget/Dependency/Platform nodes, the AppSpec and composition decompositions, the project's own component specs, design records and edit history. Removing `.spire` — and so, in Phase 24's one-step delete, the project directory that holds it — therefore leaves nothing dangling and needs no node walk. `spire-core`'s `memory_graph` has no drop-store message, so a prune by store is the only store-level door there is.

**What is deliberately not removed.** Two stores are shared: the user-level knowledge store (`~/.spire/knowledge`, corpus-keyed) and the component library's store (`<libraryRoot>/.spire/data`). Both are refused, beside the filesystem root and `$HOME`, by `project_delete::delete_targets` (`crates/spire-esp32/src/subsystems/project/project_delete.rs`, a pure function with its own unit tests). Two details of the guard matrix:

- guards are checked against the root the caller named **and** the root `resolve_project_root` resolves it to, so a wrapper directory aimed at a protected path cannot descend past the refusal;
- a root that does not exist yields no targets, so a repeated delete is a no-op (`deleted: true`, `removed: []`) rather than an error.

**The order that matters.** A SeleneDB store takes an exclusive OS lock on its WAL file. `project/open` claims the project's store for the project graph, so deleting the open project (or closing it) has to `Release` the handle first. `project/delete` does that when the target matches the open project, then clears `project_root`/`analysis` so no read answers against a store that no longer exists. Before this phase, `closeProject()` reset Swift state and left the writer lock held until the next `project/open` re-`Initialize`d the store; `project/close` is that release, and a close with nothing open is a no-op.

**Swift.** `SpireBridge.deleteProject(root:)` sends the RPC, refuses to close or forget on the core's `error`, and on success closes the UI if the deleted project was the open one and removes the recent entry (using the resolved root the core answers with). The delete affordance is a trash button in `ContentView`'s status-bar project chip, behind a destructive `.alert` (Phase 23 first put a `⋯` menu on `WelcomeView`; Phase 24 moved it to the project's own chrome). `closeProject()` now also sends `project/close` fire-and-forget, capturing the Sendable `backend` rather than the bridge.

Tests:

| Test | What it pins |
| --- | --- |
| `deleting_the_open_project_releases_its_store_and_removes_it` (`tests/project_delete_tests.rs`) | deleting the open project in one step: directory, `.spire` store, logs, snapshots and source gone; no `files` key in the reply; shared root cleared (a following `project/close` answers `wasOpen: false`) |
| `closing_a_project_releases_its_store_so_another_actor_can_open_it` | `project/close` lets a second real `MemoryGraphActor` take the WAL lock while the store stays on disk; a second close answers `wasOpen: false` |
| `deleting_a_project_removes_its_files_and_store_in_one_step` | a project that is not the open one is removed whole: directory and store gone, `removed` lists the single target |
| `the_shared_stores_and_the_filesystem_are_refused` | `/`, `$HOME` and `SPIRE_LIBRARY_ROOT` refused; the library stays; a missing root is `deleted: true` with `removed: []` |
| `delete_targets` unit tests (`project_delete.rs` tests) | the pure guard matrix: `/`, missing root, the project directory as the one target, library root, home |
| `DeleteProjectTests.swift` | the Swift envelope: `project/delete { root }` (no `files`), closing the open project on success, and a refusal leaving the recent list and open project alone |

Gates at Phase 23:

| Gate | Result |
| --- | --- |
| `cargo test -p spire-esp32 --all-targets` | 40 test-result lines: 1013 passed, 0 failed, 21 ignored, `EXIT 0` — includes the new `project_delete_tests` target (4 tests) and 5 new `project_delete` unit tests |
| `cargo test -p spire-esp32 --test project_delete_tests` | 4 passed, 0 failed |
| `cargo test -p spire-esp32 --lib project_delete` | 5 passed, 0 failed |
| `cargo clippy -p spire-esp32 --all-targets` | `EXIT 0`; no warning names a file this phase wrote — the `project_delete_tests` summary line is the shared `tests/common/mod.rs:174` `while_let_loop`, a duplicate |
| `rustfmt --edition 2021 --check` on the touched files | clean on `coordinator.rs`, `project_delete.rs` and `project_delete_tests.rs`; `mod.rs` is a one-line addition (recursing from it still reports the pre-existing `composition_graph.rs` import order, untouched here) |
| `swift build` in `ui/swift` | `Build complete!` |
| `swift test --filter DeleteProjectTests` / `CloseProjectTests` | 2 passed / 1 passed, 0 failed |

**What is still not true.** Three boundaries:

- **the knowledge store is left alone on purpose.** `~/.spire/knowledge` is corpus-keyed and shared across projects, so nothing here can tell which custom corpora a deleted project ingested; a project's self-ingested corpora therefore survive as a named follow-up rather than being guessed at;
- **delete removes the resolved project root**, which is what the recent list and `projectRoot` record; a wrapper directory above a double-nested project stays;
- **the delete is a directory removal, not a graph drop.** That is complete only because every project-owned record lives in the per-project store; a future record type written to a shared store would need its own removal here, and none exists in the graph API to call.


## Phase 24 — deleting is one step, and startup checks the two halves against the disk

Two follow-ups to Phase 23: one in the delete path, one at startup.

**Deleting is one step: graph and files together.** A project's graph is `<root>/.spire/data`, *inside* the project directory, so there was no natural "metadata only" half — the split only let a delete leave a directory that the next `project/open` would quietly re-graph. `project_delete::delete_targets(root)` now returns the one target, the project directory; `project/delete` no longer reads a `files` flag and answers `{ deleted, root, removed }`. Every guard from Phase 23 is unchanged (`/`, `$HOME`, the library root, checked against the named root and the resolved one), and the `Release`-before-`remove_dir_all` ordering still applies when the deleted project is the one that is open. There is one action, "Delete Project…", behind one destructive confirmation.

**Where delete lives now.** Phase 23 put the `⋯` menu on `WelcomeView`'s recent row. The request was the project's own home, not the choose-project screen — so the menu and `PendingDelete` are gone from `WelcomeView` (the X there now only forgets the list entry), and `ContentView`'s status-bar project chip carries a trash button beside the close button, with a destructive `.alert` that calls `SpireBridge.deleteProject(root:)`.

**Startup reconciliation.** There is no global project graph and no canonical projects folder: each project's graph is in its own directory, and the only cross-project registry is `~/.spire/recent-projects.json`, which Swift owns. So the check runs in Swift at startup (`ContentView.task`, after `checkConnection`, before the event stream), over the recent list:

- **record without files** — the directory is gone but the record remains: an orphan record, and the only thing the check deletes. It removes the record, not user data.
- **files without graph** — the directory is there but `<root>/.spire` is gone: imported, never deleted.
- **both present** — left alone.

The rule is pure and unit-testable: `ProjectReconcile.classify(directoryExists:graphExists:)` and `ProjectReconcile.plan(_:exists:)` (`ui/swift/Sources/SpireUI/Models/ProjectReconcile.swift`) sort entries into `orphanRecords`, `imports` and `healthy`, and `ProjectReconcile.reconcile(_:exists:drop:rebuild:)` is the driver's body — it drops the orphan records, asks for one rebuild per import, and counts only the rebuilds that landed (`ReconcileOutcome`). `SpireBridge.reconcileProjects()` is the disk-touching half, supplying the `FileManager` reads, `RecentProject.remove` and `importProject(root:)`. The core's `startup_phases.rs` runs only in the standalone binary, not under the GUI's FFI composition root, so a Rust startup sweep would not run in the app.

**The check says what it rebuilt, briefly.** When `reconcileProjects()` imported at least one project it leaves `SpireBridge.reconcileNotice` as `ProjectReconcile.notice(imported:)` — "Imported 1 project" / "Imported N projects", nil for none. `WelcomeView` shows it as a one-line card over the top of the pane (not in the column, so the list does not shift for a line that leaves) and clears it from a `.task(id:)` after four seconds; a project opened sooner cancels the task, which clears the notice as well rather than replaying it on the next visit to the pane. An orphan record is not announced — the list simply stops showing it.

**`project/import { root }`.** The counterpart of delete for the files-without-graph half: rebuild the graph from the file tree. It runs the same store init and analysis `project/open` runs, factored into `CoordinatorActor::bootstrap_project(deps, ffi_state, root, connect_mcp, watch)` so the two cannot drift — open passes `(true, true)`, import passes `(false, false)`. Import:

- refuses a missing directory (`No project directory to import`) — it does not create the tree, and a missing directory is the orphan-record case;
- refuses while a project is open, since the one graph actor can hold one project's store;
- refuses `/` and `$HOME` as `project/open` does;
- does not set the shared `project_root`/`analysis`, does not `SetProjectRoot` on the build actor, does not `populate_target_graph`, does not connect MCP servers, and does not start the watcher;
- `Release`s the graph before answering, so the store's writer lock is free and the next `project/open` finds no lock to displace;
- answers with `serialize_analysis`, so Swift can read the resolved root and name.

Tests:

| Test | What it pins |
| --- | --- |
| `deleting_the_open_project_releases_its_store_and_removes_it` (`tests/project_delete_tests.rs`) | one-step delete of the open project: directory, store, logs, snapshots and files gone; no `files` key; shared root cleared |
| `closing_a_project_releases_its_store_so_another_actor_can_open_it` | unchanged: `project/close` lets a second `MemoryGraphActor` take the WAL lock |
| `deleting_a_project_removes_its_files_and_store_in_one_step` | a non-open project is removed whole; `removed` lists the single target |
| `the_shared_stores_and_the_filesystem_are_refused` | `/`, `$HOME` and `SPIRE_LIBRARY_ROOT` refused; the library stays; a missing root is a no-op |
| `project_delete.rs` unit tests | the pure guard matrix, with no `files` argument |
| `importing_a_directory_builds_its_graph_and_leaves_the_files` (`tests/project_import_tests.rs`) | `project/import` creates `<root>/.spire/data`, leaves the files, reports the resolved root, leaves the shared state closed, and releases the store (a second actor claims it) |
| `an_import_is_refused_for_a_missing_directory_or_while_a_project_is_open` | missing directory, `/`, and an import while another project is open are refused with nothing written |
| `ProjectReconcileTests.swift` | `classify`/`plan` on the three outcomes; the `reconcile` driver's order and count (a refused rebuild is asked about and not counted); the notice's wording (absent at zero, singular/plural); `project/import { root }` envelope and analysis decode; a refusal returns nil without opening |
| `DeleteProjectTests.swift` | `project/delete { root }` envelope (no `files`), closing the open project, a refusal leaving the list and open project alone |

Gates at Phase 24:

| Gate | Result |
| --- | --- |
| `cargo test -p spire-esp32 --all-targets` | 41 test-result lines: 1015 passed, 0 failed, 21 ignored, `EXIT 0` — Phase 23's 1013 plus the new `project_import_tests` target (2 tests); the new target is what raises the result-line count from 40 to 41 |
| `cargo test -p spire-esp32 --test project_delete_tests --test project_import_tests` | 4 passed and 2 passed, 0 failed |
| `cargo test -p spire-esp32 --lib project_delete` | 5 passed, 0 failed (775 filtered out) |
| `cargo clippy -p spire-esp32 --all-targets` | `EXIT 0`; no warning names a line this phase wrote — the `coordinator.rs` warnings are pre-existing lines (443, 2811, 3811, 13213, 13246), and the test targets' one warning is the shared `tests/common/mod.rs` duplicate Phase 23 also noted |
| `rustfmt --edition 2021 --check` on the touched files | clean on `coordinator.rs`, `project_delete.rs`, `project_delete_tests.rs` and `project_import_tests.rs` |
| `swift build` in `ui/swift` | `Build complete!` |
| `swift test --filter 'deleteProjectSends\|refusedDeleteLeaves\|closeProjectReturns\|reconcile\|importProject\|refusedImport'` | 9 passed, 0 failed (2 delete, 1 close, 4 reconcile — classifier/plan, driver, notice — 2 import) |
| `swift test` (full suite) | 173 tests in 10 suites passed, `EXIT 0`; the only warnings are pre-existing (`SpireUITests.swift:191`, a SwiftTerm bundle warning), none on a line this phase wrote |

**What is still not true.** Boundaries, named rather than hidden:

- **the knowledge store is left alone on purpose.** `~/.spire/knowledge` is corpus-keyed and shared across projects, so nothing here can tell which custom corpora a deleted project ingested; a project's self-ingested corpora survive as a named follow-up;
- **delete removes the resolved project root**, which is what the recent list and `projectRoot` record; a wrapper directory above a double-nested project still stays;
- **the startup check lives in Swift, not Rust.** `startup_phases.rs` runs only in the standalone binary, and the recent list is Swift's alone — so a headless run of the binary does not reconcile it (it has no registry to reconcile);
- **import is driven by the registry.** A directory with files but no `.spire` that is *not* in `recent-projects.json` is not discovered — there is no canonical projects folder to scan;
- **import runs before anything is open.** If the user opens a project while the startup loop is still importing, the remaining imports are refused by the core and retried at the next startup;
- **the notice covers imports only.** A forgotten orphan record is silent — the list simply stops showing it, and the detail is only in the log (`reconcile: dropped orphan record …`). And the notice is the welcome pane's: it clears after four seconds, or when a project opens, and does not follow the user into that project.

## Phase 25 — the graph is the record, and the file is its projection

The plan is `docs/graph-single-source-of-truth-plan.md`; this is its first three phases, and the
half of the fourth a suite with no store can run.

The file wore three hats at once: **rendered projection** (written by `write_component_spec_file`),
**fallback source** (read by `implied_component_spec` when the graph held nothing) and **hand-editable
peer** (edited by a person, then reconciled by `component_provenance`). A rendered projection cannot
also be a source without making "the file and the graph disagree" a question with no answer: the
audit refused a copy that stated something else and the repair refused to write over it, so a hand
edit was a second record nothing could settle.

The inversion is one sentence: **the file is stale → regenerate it**, where it used to be **the file
disagrees → refuse the repair**. A hand edit is now a one-way import, once, and a projection every
time after.

**History is the graph's (Phase 1).** The anchor's `rendered` property only holds the current
projection and the store's `merge_node` that keeps it is a delete-and-reinsert, so the anchor could
not answer "what did this look like before". `component_history.rs` appends a version record
(`node_type = "idf_component_version"`, `subtype = "spec_version"`) from every
`store_component_spec` — the version number, the rendered YAML at that version, its fingerprint, a
one-line summary and the timestamp, **appended, never rewritten**. Recording an **identical** spec is
a no-op, which is what makes "regenerate idempotently" safe to run on every repair.

- `record_component_version(graph, library, spec) -> Result<u32, String>` — called by
  `store_component_spec`; returns the version standing for that content, new or existing.
- `list_component_versions(graph, library, name) -> Result<Vec<ComponentVersion>, String>` — newest
  first, scoped by **both** the component and its library.
- `diff_component_versions(graph, library, name, from, to) -> Result<VersionDiff, String>` — the
  changed lines between two rendered projections (LCS line diff, hunks carrying removals first).
- `rollback_component_spec(graph, library, name, target_version, source) -> Result<ComponentSpec, String>`
  — restores an old version **as a new version**: re-stored and re-decided, so a rollback can itself
  be rolled back.

**The copy is only ever an import (Phase 2).**

- **`implied_component_spec` mints from the tree and the catalogue and nothing else** — the manifest's
  `SPIRE_COMPONENT_KIND` and `component_rows`. It no longer reads `SPIRE.component.yaml`, so a file
  can never seed a record the person did not write through a door.
- **`component_persist::imported_component_spec`** (`:568`) is the one read of the copy, and
  `backfill_component_spec` (`:600`) is its one caller, reached only when `load_component_spec`
  answers `None`. It is the store-less import made explicit: the copy reaches the graph **once**, the
  record it stores is decided `ComponentSource::Stub` whatever the copy claimed to be, and the facts
  the store refuses (another part's document) are dropped rather than the record. A copy that
  disagrees with its own manifest is refused by `check_kind`, naming both.
- **`component_provenance::stale_projection(root, name, stored) -> Option<String>`** replaces the
  whole field-by-field comparison: a copy that is not `render(stored)`, or that does not parse, or
  that parses to another component's name, is **stale**. It is not a finding about the record —
  `problems` is `provenance_problems` alone now, and `record_disagreements`, `field_disagreements`,
  `facts_disagreement`, `states_everything`, `documents` and `device_summary` are deleted.
- **`repair_component` treats a stale copy as a correction** (`RepairKind::Render`): a sound record is
  rendered over its copy, idempotently; a record it cannot make followable is refused instead of
  projected, and the refusal is the provenance problem's own words. It refuses outright when the
  graph holds no spec: the door does not mint a record from a copy, only `backfill` imports one.
- **`RepairKind::Adopt` and `SpecOrigin::File` are gone** — the graph is authority, never the copy's
  words, and no repair has a branch that reads a record out of a file.
- **Phase 3 landed with this**: every write of the copy (`idf_add_component`, `idf_component_edit`,
  each repair branch) sits inside the `Ok` arm of `store_component_spec`, so nothing is ever
  projected that the graph does not hold; a library is not store-less either
  (`CoordinatorActor::component_graph_for` opens `<library>/.spire/data`).

**Phase 4 landed after that commit** — the marker and the check that needs a store:

- **The rendered copy says it is generated.** `component_spec::RENDERED_MARKER` opens every render with
  `# generated — do not edit` and a line naming the memory graph as the record. A YAML comment, so
  `parse_yaml` skips it like any other — and it lives in `render_yaml`, not in the writer, so a copy
  that lacks it is not the file the graph renders: stale, regenerated over by `RepairKind::Render`.
  All 14 shipped copies were re-marked in the same change (prepending the header to each, which is
  byte-identical to re-rendering them, since each was already `render(parse(copy))`).
- **`component_provenance::stale_projections(mg_tx, root)`** (`:676`) is the graph half: for every
  component of a library it names the copy that is not `render(stored)` (the `stale_projection`
  sentence), the copy that states a record the graph does not hold, and the record that cannot be
  read. A component with no copy, and a shipped component, are not listed — a projection nobody wrote
  has not fallen behind, and the framework's record is the template's.
- **`examples/reconcile_component_specs.rs --verify`** prints that list and fails the run on any entry;
  `make verify-components` runs it over a **copy** of `idf/.spire/data`, so the app may be running.
  Nothing is written: a stale copy is regenerated by `SPIRE_REPAIR=1`, one correction per component per
  run.

**The last read of the copy was closed after that commit.** `idf_projects::component_provides` answered a
library's capability paths by reading `components/<name>/SPIRE.component.yaml`, because it held no store
handle — the one door into a component's contract that Phase 3 had left on the file. It takes the graph
now: `component_provides(mg_tx, root, name)` asks `component_persist::load_component_spec` under
`edit_history::library_name(root)` and answers `spec.provides`; `library_facts(mg_tx, root)` became
async to pass the handle through and its one caller (`CoordinatorActor`'s compose handler) resolves it
with `component_graph_for(root)` — the library's own store, the same handle every other leg of a
component's record uses. The tree still answers what a library has and what each component's kind is (the
kind is the manifest's own statement of itself); the record answers what it provides. A component with no
record provides nothing, and a `SPIRE.component.yaml` on disk for one is not read — that is the rule
Phase 2 made, applied to the last place it was not.

The Swift side is prose only: `ComponentStatus.swift`'s `problems` doc no longer lists the copy among
the findings, `specSummary` names the graph rather than the file for a filled or stale record, and
`Controls.swift`'s legend drops "the SPIRE.component.yaml beside it disagreeing with the graph" from
the audit's meaning and adds the kind and the device beside the three requirements.

Tests:

| Test | What it pins |
| --- | --- |
| `distinct_stores_append_versions_and_an_identical_re_store_does_not` (`component_history.rs:448`) | versions in order, one per distinct content; an identical re-store writes nothing and returns the existing number |
| `one_librarys_versions_are_not_anothers` (`:493`) | two libraries' `sps30` histories do not mix |
| `diffing_two_versions_reports_only_the_changed_lines` (`:515`) | the diff is the changed lines, not the whole render |
| `a_diff_of_identical_renders_is_empty_and_a_hunk_orders_removals_first` (`:555`) | an empty diff, and a hunk's removal before its addition |
| `a_rollback_restores_the_old_spec_as_a_new_version_and_keeps_the_history` (`:589`) | a rollback is a revert: the old spec stands as the next version and the chain is kept |
| `rolling_back_to_an_absent_version_is_refused` (`:643`) | a version that is not there is refused, nothing stored |
| `a_copy_that_has_drifted_from_the_record_is_stale_and_not_a_finding` (`component_provenance.rs`) | a copy the graph did not render is stale, and `problems` stays empty |
| `a_copy_whose_prose_moved_is_stale` / `a_copy_that_is_not_a_spec_is_stale_as_it_stands` / `a_copy_that_names_another_component_is_stale` | the three ways a copy is not this component's projection |
| `the_first_store_imports_a_copy_once_and_the_repair_records_the_parts_own_document` (`tests/component_provenance_tool_tests.rs:354`) | a legacy copy citing another part's document imports its prose once with the fact dropped, the audit reports the missing own document, and `idf_component_repair` records the part's page |
| `a_repair_regenerates_a_copy_the_graph_did_not_render` (`:1011`) | a hand-edited copy is rendered over from a sound record, with no finding raised first |
| `a_repair_refuses_to_project_a_record_it_cannot_follow` (`:899`) | a record the audit reports is refused rather than projected, and the copy is left untouched |
| `a_repair_of_a_component_with_no_record_is_refused_and_mints_nothing` (`:771`) | the repair door does not mint from a copy |
| `the_import_reads_the_copy_the_first_store_backfills_from` / `an_import_refuses_a_copy_that_disagrees_with_the_manifest` / `an_import_drops_a_fact_the_store_refuses_and_keeps_the_rest` (`component_persist.rs:1437`) | the one read of the copy: what it takes, what it refuses, what it drops |
| `every_shipped_copy_is_the_render_of_the_record_it_states` (`tests/component_spec_tests.rs:447`) | every `idf/components/*/SPIRE.component.yaml` is byte-for-byte `render_yaml` of the record it states — the no-graph half of Phase 4 |
| `a_rendered_copy_opens_with_the_generated_marker` (`component_spec.rs`) | the render opens with `RENDERED_MARKER`, `parse_yaml` of it is the spec, and a copy without the marker is the same spec merely not the file the graph renders |
| `a_copy_that_is_not_the_render_of_its_record_is_named_and_a_repair_clears_it` (`tests/component_provenance_tool_tests.rs`) | `stale_projections`: clean after the add, one sentence for a hand-edited copy (and no audit finding), cleared by a correction, one sentence for a copy with no record behind it, nothing for a component with neither |
| `a_component_provides_what_its_record_states` (`idf_projects.rs`, was `…_what_its_manifest_states`) | `library_facts` answers `provides` from the record; a `SPIRE.component.yaml` the graph holds no record for answers nothing |

Gates at Phase 25:

| Gate | Result |
| --- | --- |
| `cargo test -p spire-esp32` (full, on the committed tree) | 34 test-result lines: 1021 passed, 4 failed, 21 ignored — the 4 failures are `system_flow_tests` at `cmake` configure, because Ninja is not installed on this machine |
| `cargo check -p spire-esp32 --all-targets` and `cargo clippy -p spire-esp32 --all-targets` (the committed tree with the in-flight `sen66` work stashed) | `EXIT 0` each; the full suite on that tree is the 1021 run above |
| `cargo test -p spire-esp32 --lib a_component_provides_what_its_record_states a_librarys_facts_are_what_a_design_is_told` | 2 passed, 0 failed (`a_librarys_facts…` also passes in the full run) |
| `cargo fmt -p spire-esp32 -- --check` | clean for every file this commit touches; the differences the tree still reports are in `startup_phases.rs`, `regenerate_component.rs`, `composition_graph.rs`, `idf_component_edit_tests.rs` and the `idf_projects.rs` regions the in-flight `sen66` work owns |
| `cargo test -p spire-esp32 --lib a_rendered_copy_opens_with_the_generated_marker` | 1 passed, 0 failed |
| `cargo test -p spire-esp32 --lib component_provenance` | 10 passed, 0 failed |
| `cargo test -p spire-esp32 --test component_provenance_tool_tests` | 17 passed, 0 failed (16 before `a_copy_that_is_not_the_render_of_its_record_is_named_and_a_repair_clears_it`) |
| `cargo test -p spire-esp32 --test component_spec_tests` | 7 passed, 0 failed (6 before `every_shipped_copy_is_the_render_of_the_record_it_states`) |
| `make verify-components` | runs: 19 components asked, 3 shipped, 0 problems, 1 stale projection — `sen66`, whose copy in the worktree is ahead of the library's record (in-flight, uncommitted work); the other 13 shipped copies are `render(graph)` |
| `cargo test -p spire-esp32 --lib component_spec` | 23 passed, 0 failed |
| `cargo test -p spire-esp32 --test component_backfill_tool_tests --test component_spec_tool_tests --test integration_tests` | 7, 9 and 17 passed, 0 failed |
| `cargo clippy -p spire-esp32 --all-targets` | `EXIT 0`; no warning names a line this phase wrote — the one warning in `component_history.rs` (`sort_by` → `sort_by_key`, `:187`) was fixed here, and the `idf_projects.rs` / `coordinator.rs` / `build_manager.rs` warnings are pre-existing lines |
| `swift test` in `ui/swift` | 173 tests in 10 suites passed, `EXIT 0` (prose-only edits in `ComponentStatus.swift` and `Controls.swift`); the only warning is the pre-existing SwiftTerm bundle creator |

**What is still not true.** Boundaries, named rather than hidden:

- **a hand edit that keeps canonical bytes is invisible to the suite.** Only the store knows whether
  the record moved on: `stale_projections` asks it, and `make verify-components` is the run that
  fails — the suite itself has no store to ask, and the graph half of Phase 4 is a make target rather
  than a `cargo test`;
- **`docs/graph-authoritative-scaffold-plan.md` and `docs/component-requirements-rationalisation-plan.md`**
  still name symbols this phase deleted (`record_disagreements`, `states_everything`); they are
  historical plans and were left as written.

## Phase 26 — a composition's history is the graph's

The plan is `docs/graph-single-source-of-truth-plan.md`; this is its **Phase 5a**, the first pair after the
component one — and the direction is not the component one.

Phase 25 could invert its pair because a component's `SPIRE.component.yaml` was a *rendered export*: an
export cannot also be a record without making "the file and the graph disagree" a question with no answer.
A composition's file is an **authored** record on purpose: a person writes `composition.spire`, comments and
all, reviews it in a pull request, and every door in the tree says the same thing — a design changes by
editing that file (`write_composition` keeps a hand-edited file byte for byte, `save_composition` writes
what was typed, `design_for_scaffold` lets the tree's design win over the caller's). Inverting *that* would
cost the one thing a composition has that a record cannot hold: the person's own file.

So the projection rule applies to the derived half, and the graph keeps the half a file cannot:

| | the record | the projection | history / diff / rollback |
| --- | --- | --- | --- |
| component spec | the graph | `SPIRE.component.yaml` (`# generated — do not edit`) | `component_history` |
| composition | `composition.spire` | `SPIRE.application.json` (rewritten on disagreement); the graph's `idf_composition` decomposition | `composition_history` (this phase) |

**What the graph could not answer.** The anchor's `composition` property holds the *current* render, and
the `merge_node` that keeps it — like every decomposed node — is a delete-and-reinsert. So the graph knew a
project's design only as it stood: "what did this state before the edit?" had no answer, and there was
nothing for a rollback to rebuild from. The design record is a single upserted node too, so a decision
history is not queryable either — only the composition's versions are, and this phase adds them.

**Landed.** `composition_history.rs` appends a **version record** (`node_type = "idf_composition_version"`,
`subtype = "composition_version"`, named `{project}::composition::v{n}`) from every
`store_composition_graph`, the way `component_history` appends one from every `store_component_spec`:

- `record_composition_version(graph, project, spec) -> Result<u32, String>` — called by
  `store_composition_graph`; returns the version standing for that content, new or existing. The
  fingerprint is `decision::fingerprint(spec)`, the value a `DesignRecord`'s decision carries for the same
  design — so a rollback to a version a decision was taken on reads `DesignFreshness::Current` again. An
  **identical** re-store records nothing (a re-scaffold of the same design must not grow the chain).
- `list_composition_versions(graph, project) -> Result<Vec<CompositionVersion>, String>` — newest first,
  scoped by the project; a version carries its number, timestamp, fingerprint, a one-line summary (the
  description's first line capped, or `{project} v{n}` when the design has no prose) and the rendered
  `composition.spire` at that version (`render_composition`).
- `diff_composition_versions(graph, project, from, to) -> Result<VersionDiff, String>` — the changed lines
  between two renders; the LCS line diff is `component_history::diff_rendered`, re-exported
  (`VersionDiff`, `DiffKind`, `DiffLine`) rather than written a second time.
- `rollback_composition(graph, project, target_version) -> Result<ApplicationSpec, String>` — parses the
  version's render back, stores it through `store_composition_graph` and answers the spec, so the
  rollback **is** the next version: the one it came from stays in the chain. `composition.spire` is not
  written — the file is the person's.

Version records are their own node type, which is what keeps the composition's own reader blind to them:
`load_composition_graph` walks `node_type = "idf_composition"` children, so a version is never read back as
part of the design, exactly as the component versions are never read back as part of the spec.

**Two existing tests moved with it.** `composition_persist`'s `FakeGraph` gained `StoreAttrNode` and
`QueryAttrNodesWhere` (the two messages the version record uses), and the two stores that asserted "one
`AttrNode` per `CompositionNode`" now count **composition** nodes and assert the version record beside
them — one after a store, still one after a second identical store.

Tests at Phase 26:

| Test | What it pins |
| --- | --- |
| `a_store_appends_a_version_and_an_identical_re_store_does_not` (`composition_history.rs`) | v1 after the first store with the neutral `pm25-meter v1` summary; an identical re-store appends nothing; an edited design is v2, newest first, rendering `render_composition` and carrying a new fingerprint |
| `one_projects_versions_are_not_anothers` | two projects keep two chains; `pm25-meter` has only its own v1 |
| `diffing_two_versions_reports_only_the_changed_lines` | from the bare meter to the described one: exactly one added line, the description; the framework and board lines are omitted |
| `diffing_an_absent_version_is_refused` | `no composition version 9` by name |
| `a_rollback_restores_the_old_design_as_a_new_version_and_keeps_the_history` | rollback to v1 appends v3 with v1's fingerprint, keeps v2, `load_composition_graph` now states the restored design, and a design record taken on v1 reads `Current` again |
| `rolling_back_to_an_absent_version_is_refused` | `no composition version 4` by name |
| `a_versions_fingerprint_is_the_one_a_decision_on_it_carries` | the version's fingerprint equals `DesignRecord::now(&spec, …).decision.fingerprint` for the same design, and an edited design is another fingerprint |
| `storing_then_loading_a_composition_roundtrips_through_the_memory_graph` (moved) | one `idf_composition` node per `CompositionNode` **plus** one version record, of a type the composition reader never walks |
| `restoring_a_composition_upserts_nodes_and_load_dedupes_relationships` (moved) | a second identical store leaves one version record, not two |

Gates at Phase 26 (measured on the working tree, which also carries the in-flight `sen66` work):

| Gate | Result |
| --- | --- |
| `cargo check -p spire-esp32 --all-targets` | `EXIT 0` |
| `cargo test -p spire-esp32 --lib composition_history` | 7 passed, 0 failed |
| `cargo test -p spire-esp32 --lib composition_persist` | 12 passed, 0 failed |
| `cargo test -p spire-esp32 --lib` | 789 passed, 0 failed, 7 ignored |
| `cargo test -p spire-esp32` (full: 31 targets, then the 2 the failing binary cut short, plus doc-tests) | 34 test-result lines: 1029 passed, 4 failed, 21 ignored — the 4 are `system_flow_tests` at `cmake` configure (Ninja is not installed on this machine), the same 4 as at Phase 25 |
| `cargo test -p spire-esp32 --test targeted_edit_live_measurement --test tool_orchestrator_tests` | 30 passed, 0 failed, 2 ignored (cargo stops at the first failing binary, so these ran on their own) |
| `rustfmt --edition 2021 --check` on `composition_history.rs`, `composition_persist.rs`, `mod.rs` | clean |
| `cargo clippy -p spire-esp32 --all-targets` | `EXIT 0`; the tree's pre-existing warnings are all there, and none names a line in `composition_history.rs` or `composition_persist.rs` |

**What is still not true.** Boundaries, named rather than hidden:

- **nothing reads the chain yet.** `composition_history` is an API the store keeps, exactly as
  `component_history` is: no door, tool or screen lists the versions, diffs two of them or rolls a design
  back. The chain exists so the store's own answers can be asked; wiring a door is the phase that would
  have to say what a rollback does to `composition.spire`;
- **the file's history is still git's.** `composition.spire` is the record, so a person's edits are
  versioned by their commits; the graph's chain holds the designs the *pipeline* stored (a scaffold, an
  accepted design, a rollback) — complements, not substitutes;
- **`SPIRE.application.json` carries no generated marker.** The component projection opens with
  `# generated — do not edit`; JSON has no comments, so declaring the record generated is a shape decision
  (a reserved field, which `parse_spec` ignores today) rather than a copy of the component one. The record
  is already write-only and rewritten on disagreement, so the rule holds and the declaration does not;
- **the design record is one upserted node.** `store_design_record` overwrites the previous decision
  (`Decision.version` counts them), so the *decisions* are not a chain the way the compositions now are;
- **boards and catalogue rows are untouched.** They are the rest of Phase 5's pair list and neither has a
  graph record yet, so the direction there is the component one and each needs its own section in the plan
  before any code moves.


## Phase 27 — the record says on its own face that it is not the record

The plan is `docs/graph-single-source-of-truth-plan.md`; this is what its **Phase 5b** had left as a
decision. The two pairs Phase 5b names are unchanged and still move no code: a **board's** authority is the
catalogue YAML with the graph nodes a projection `BootstrapPlatforms` deletes and reseeds, and a
**catalogue row** needs nothing at all because `component_rows::Row` is a `&'static` table that is already
the single authority. What this phase lands is the third thing Phase 5b stated: the declaration
`SPIRE.application.json` carries.

| | before | after |
| --- | --- | --- |
| the record's form | two `serde_json::to_string_pretty` calls, one per writer | `idf_projects::render_application_record`, called by both |
| the record's face | nothing says what the file is | `"generated": "written from composition.spire — do not edit"` first |
| a record found without it | — | differs from what the composition renders to, rewritten once, then byte-stable |

**Why a field and not a comment.** The rendered component copy opens with `# generated — do not edit`
(`component_spec::RENDERED_MARKER`); JSON has no comments. So the declaration is the reserved key
`generated`, which `ApplicationSpec` (`spire-core/src/app_model/application.rs`) does not declare — the
struct carries no `deny_unknown_fields` and `parse_spec` is a plain `serde_json::from_str`, so the key is
dropped by construction. **No `spire-core` change**: the field is a line of the projection, not part of the
design, and nothing has to keep it true because the renderer writes it every time.

**Landed** (all in `crates/spire-esp32/src/build/idf_projects.rs`):

- `APPLICATION_GENERATED` — the sentence: `written from composition.spire — do not edit`;
- `render_application_record(spec) -> Result<String, String>` — the record: the declaration first, then the
  spec's own fields in the order the struct declares them. A private wrapper with `#[serde(flatten)]`
  rather than a `serde_json::Value`, because a `Value` is a `BTreeMap` and would sort every field of the
  record alphabetically;
- both writers routed through it — `application_scaffold` (the `structural` record written beside
  `composition.spire`) and `read_application_and_sync_record` (the sync). Neither has a `to_string_pretty`
  of the record left, so neither can emit one without the declaration.

**Only where the record is a projection.** `read_application_and_sync_record` returns before writing when
there is no `composition.spire`, so a tree whose record is its only statement of its design (scaffolded
before the composition existed) is never rewritten and never gains a field that would be untrue of it.
Docs: `docs/composition-format.md` (the paragraph and the reading/writing table), `docs/glossary.md` (the
*record* bullet), `docs/graph-single-source-of-truth-plan.md` (status, the Phase 5 and 5b headings, and the
landed paragraph).

Tests at Phase 27:

| Test | What it pins |
| --- | --- |
| `the_record_declares_itself_generated_and_reads_back_as_its_design` | the record opens with `"generated"`, its value is `APPLICATION_GENERATED`, and `parse_spec` reads the record back **equal** to the spec — the two halves of the reserved field |
| `a_record_without_the_declaration_is_given_it_once_and_then_left_alone` | a record as scaffolds used to write it is rewritten by the sync into exactly `render_application_record(spec)`, and a second sync leaves the bytes alone |
| `reading_a_design_writes_nothing_and_settling_it_writes_the_record` (extended) | the record-only tree keeps a record that carries no declaration — the sync wrote nothing into it |

Gates at Phase 27 (the `sen66` work was set aside for the edit and restored after, so the numbers are
this phase's alone):

| Gate | Result |
| --- | --- |
| `cargo test -p spire-esp32 --lib idf_projects::tests` | 161 passed, 0 failed, 2 ignored |
| `cargo test -p spire-esp32 --lib` | 790 passed, 0 failed, 7 ignored |
| `cargo clippy -p spire-esp32 --all-targets` | `EXIT 0`; 19 warnings (16 duplicates), none on a line this phase wrote |
| `rustfmt --edition 2021 --check crates/spire-esp32/src/build/idf_projects.rs` | 6 diffs, all six already at HEAD (`7354`, `7576`, `14626`, `14635`, `14852`, `14889`) and **none** in the new code — the tree was `cargo fmt --check`-red on this file before this phase, and the in-flight `sen66` work is what reformats those six |

**What is still not true.** Boundaries, named rather than hidden:

- **Phase 26's third bullet is answered.** "`SPIRE.application.json` carries no generated marker" — it does
  now, as a reserved field; the rest of that bullet (the record is write-only and rewritten on
  disagreement) is unchanged;
- **boards are untouched.** The catalogue YAML stays the record, the graph nodes stay the projection, and
  there is still no chain for a board — Phase 5b says what the move would be (`platform_version`, a type
  `BootstrapPlatforms` cannot delete) and why a render out of the graph is not in reach yet;
- **catalogue rows are untouched, and need nothing.** The row table is the only authority already;
- **nothing reads the chain yet.** `composition_history` is still an API with no door;
- **a record-only tree never gains the field.** Its record is the design, not a projection of one, and the
  declaration would be false of it. It may never be written by this renderer at all.


## Phase 28 — the gate starts from an empty build, and sen66 covers the whole command table

This is not a phase of `docs/graph-single-source-of-truth-plan.md`. It is the `sen66` work every phase
since 25 was measured beside, landed in two commits: a fix to the host-test gate, and the driver for
the command table the rewritten device-facts document states. Two follow-ups closed the gaps the
landing named — the record's description revised through `idf_component_spec`'s own body, and the
store's `device-facts` corpus re-installed and re-ingested — and both are stated below.

| | before | after |
| --- | --- | --- |
| the gate's configure | `cmake -S test -B test/build` over whatever `build/` held | `clear_host_build` removes it first |
| sen66's command words | 9: start, stop, data-ready, read, serial, the heater pair, fan cleaning, VOC state | 26: those 9 and product name/type/version, device status read and clear, reset, raw values, number concentrations, the VOC and NOx tuning sets read and written, CO₂ self-calibration, ambient pressure, sensor altitude, forced recalibration, CO₂ factory reset, temperature offset and acceleration |
| sen66's header | 10 methods | 32, each reporting failure by returning `false` |
| `crates/spire-esp32/resources/device-facts/sen66.md` | 99 lines, the commands as prose bullets | 123 lines: a table of the 26 commands (argument, reply, wait), then argument words, framing, reply structure, checksum and what a bad reply looks like |

**The gate: a cache another CMake wrote.** `build_host_test` configures and then builds with
`--clean-first`, which empties the object files and **not** CMake's cache. A `build/` a different CMake
wrote is not something a configure can repair: a directory half-rewritten by two versions — ESP-IDF's
vendored 3.30.2 beside a system 4.x, which is what a shell that once sourced `export.sh` leaves behind
— dies in the compiler probe (`#include nested too deeply`, a page of errors, a sub-second failure)
before it reads a source file. At the gate that is a **broken compiler on a tree that is fine**, the
one verdict the gate must never produce. So the gate does not try to tell a good cache from a bad one:
`clear_host_build(test_dir)` removes `test/build/` and `build_host_test` calls it before the
configure — the same decision `--clean-first` is, one layer up. The configure a fresh directory costs
is small beside the compile the gate always pays for. Docs: §6b of `docs/esp-idf-architecture.md`.

**sen66: the table is the scope.** The rewritten `device-facts/sen66.md` states the part's whole
conversation, and the driver now answers every row of it: the 26 `kCmd*` constants in `sen66.cpp` are
the 26 rows of the document's table. The measurement loop is unchanged in shape — start once, watch for
data-ready, take one nine-word sample, stop — and everything around it is the rest of the table: the
identity and status group, raw values and number concentrations, the two tuning parameter sets read and
written, and the CO₂ configuration (self-calibration, pressure, altitude, forced recalibration, factory
reset) beside the temperature offset and acceleration. The invariants hold across the additions: a
driver owns its bus handle and takes no board facts, reaches the bus through `bus_write` / `bus_read` /
`bus_write_read` plus the part's own `bus_delay_ms`, and reports failure by returning `false`, never by
logging. A reply whose checksum disagrees is still a failed reading, and the forced-recalibration
correction is the raw feedback word the document names (`0xFFFF` = failed).

**The projection kept its one sentence, and the table stayed in the facts.** The same batch had
rewritten `description` in `idf/components/sen66/SPIRE.component.yaml` into a catalogue of the
commands. A projection is not a record: the graph holds the record, `make verify-components` reported
the copy as `not the file the graph renders for it`, and nothing imports a hand edit back into a record
(Phase 3 — the import is the store-less first store, and nothing else). The catalogue is protocol, and
protocol is what the facts document is for, so the line was reverted: the record keeps its one-sentence
contract ("… read by command over I2C") and the protocol is the table the edit's prompt retrieves. A
person who wants those words in the record's prose has the door that exists for them —
`idf_component_spec` (`component_persist::revise_component_spec`), the component pane's **Contract**
card — which stores the spec and re-renders the copy in the same call, so the two cannot disagree
afterwards.

**The catalogue then went through the door, and it is the record that says it now.** The door was
reported as unreachable on a machine whose app is not up, which is what a coordinator method is from a
shell; so the door has a shell form — `crates/spire-esp32/examples/revise_component_spec.rs` — driving
the same `component_persist::revise_component_spec` (the same `check_kind`, the same `validate`, the
same answer) against the library's own store at `idf/.spire/data`, with the app quit and the store
copied to `/tmp` first. The answer: `changed: true`, `source: filled` — the door the record already
arrived through, re-decided rather than rewritten, since revising a fill's prose is not un-filling it —
and the rendered `SPIRE.component.yaml` came back **byte-identical to the copy the hand edit had made**:
stored spec, recorded decision and render in one call. `make verify-components` afterwards: 19 asked,
3 shipped (3 with a leftover spec), 0 problem(s), 0 stale projection(s). The record's `description` is
the 797-character table of the 26 commands; its `invariants`, `provides`, `device` and `facts` are the
ones it already had.

**And the store's facts follow the shipped document.** The `device-facts` corpus the store held had
been installed by a binary that predated the rewrite. Two calls bring it level, in this order and for
this reason: `install_rag_bundles` (under `SPIRE_APP_NAME=spire-esp32`, or it installs into
`~/.spire/spire/knowledge`, which the app never opens) rewrites the nine manifests and copies each
shipped document into `~/.spire/spire-esp32/knowledge/device-facts/docs` — 11 documents → 14, gaining
`sen66.md`, `sd_card.md` and `veml7700.md`, `sen66.md` byte-identical to the shipped one; the ingest is
the separate, deliberate step, `rag_ingest_check device-facts` (spire-core, the real embedder):
`INGEST OK domain=device-facts chunks=14 entities=0 rels=0 skipped=[]`, and `rag_domain_check
device-facts` reads back 14 chunks and one source row. Nothing was duplicated by the re-ingest: a
chunk's node name is `sha256(domain:rel:index)[..16]`, so an unchanged document merges on the node it
already has and only the three new documents add theirs. `regenerate_component sen66` now retrieves the
protocol its record names.

**Formatting, carried by the same batch.** `startup_phases.rs`, `composition_graph.rs`,
`idf_component_edit_tests.rs` and `regenerate_component.rs` were already `cargo fmt --check`-red at HEAD
— the six diffs Phase 27 named in `idf_projects.rs` were the same red — and the batch is the
rustfmt-clean form of all five files. Each was checked as pure formatting: the HEAD file run through
`rustfmt --edition 2021` is byte-identical to the tree's.

Tests at Phase 28:

| Test | What it pins |
| --- | --- |
| `a_stale_host_build_directory_is_cleared_before_configure` (`idf_projects.rs`) | a `build/` holding a `CMakeCache.txt` from another version is gone after `clear_host_build`, and a first run with no directory is not an error |
| `sen66_test` (`idf/components/sen66/test`, `ctest`) | the protocol on the host against the fake bus, in sections for the probe, the measurement loop, the accuracy commands, the VOC state, identity and status, the raw and number-concentration reads, the tuning sets, the CO₂ configuration and temperature compensation — with the malformed answers a bench teaches: a frame too short, a bad checksum, no answer at all |

Gates at Phase 28 (both landings on top of `6fcd570`):

| Gate | Result |
| --- | --- |
| `cmake -S idf/components/sen66/test -B <empty dir> && cmake --build … && ctest` | 1/1 passed |
| `cargo test -p spire-esp32 --lib` | 791 passed, 0 failed, 7 ignored |
| `cargo test -p spire-esp32 --test idf_component_edit_tests` | 5 passed, 0 failed |
| `cargo test -p spire-esp32 --test component_spec_tests` | 7 passed, 0 failed |
| `cargo fmt -p spire-esp32 --check` | clean |
| `cargo clippy -p spire-esp32 --all-targets` | `EXIT 0`; 19 warnings (16 duplicates), the set Phase 27 measured, none on a line this phase wrote |
| `make verify-components` | `EXIT 0`, 0 stale projections |

The two follow-ups, in the order they ran (the app quit throughout: it holds `idf/.spire/data` and the
knowledge store):

| Command | Result |
| --- | --- |
| `cp -R idf/.spire/data /tmp/spire-data-before-phase28` | the store as the landings left it, kept in case the door wrote wrong |
| `revise_component_spec sen66 --description-file /tmp/sen66-description.txt` | `changed: true`, `source: filled`; `SPIRE.component.yaml` byte-identical to the reverted hand edit |
| `make verify-components` | `EXIT 0`; 19 asked, 3 shipped, 0 problem(s), 0 stale projection(s) |
| `SPIRE_APP_NAME=spire-esp32 cargo run -p spire-esp32 --example install_rag_bundles` | 9 corpora installed into `~/.spire/spire-esp32/knowledge`; `device-facts/docs` 11 → 14 documents |
| `SPIRE_APP_NAME=spire-esp32 cargo run --example rag_ingest_check device-facts` (spire-core) | `INGEST OK domain=device-facts chunks=14 entities=0 rels=0 skipped=[]`; `LIST_SOURCES` one row, `status=ok chunks=14 files=14` |
| `SPIRE_APP_NAME=spire-esp32 cargo run --example rag_domain_check device-facts` (spire-core) | `device-facts  chunks=14  src_rows=1  entities=0`, read from a fresh process |

**What is still not true.** Boundaries, named rather than hidden:

- **the driver is proved on a host only.** No board ran it, so the passing gate says
  `Verified::HostOnly`'s caveat and nothing more, and a fake bus cannot tell a wrong wait from a right
  one;
- **no composition names sen66.** Nothing in `idf/main` uses the component, so the rewrite moves no
  product's behaviour;
- **the corpus was ingested through a harness, not from RagView.** The 14 chunks are the store's, and
  `rag_domain_check` reads them back from a fresh process; what has not happened is the app's own
  RagView ingest and notice of it, so the pane's idea of the corpus is refreshed the next time the app
  runs.
