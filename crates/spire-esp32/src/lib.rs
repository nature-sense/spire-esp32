// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! `spire-esp32` — the ESP32/ESP-IDF development domain.
//!
//! ESP-IDF project scaffolding (`idf_projects`), the `idf.py` build module, the
//! application/composition spec (`application_spec`), the ESP-IDF environment
//! doctor (`idf_env`), C++/Rust AST parsing (`ast_parse`), the platform registry
//! types, the build/project/planning subsystems, the coding actors
//! (coordinator, system, build manager, plan orchestrator, ...), the
//! composition root / standalone binary, and the C ABI (`ffi`) exported as
//! `libspire_esp32.dylib` for the Swift UI.
//! The generic actor runtime + in-process tools live in `spire-actor` and
//! `spire-core`; this crate depends on them.

pub mod actors;
pub mod build;
pub use build::{
    AstEdgeData, AstNodeData, AstParseResult, BuildModuleMessage, BuildOptions, BuildOutput,
    CmakeBuildModule, IdfBuildModule, ModuleCapability, ParseSummary, RustSourceModule,
    TestOptions,
};
pub mod device;
pub mod ffi;
/// The one place that speaks to the memory-graph actor on behalf of a stored spec (property codec,
/// node/edge round-trips, `{scope}::{logical}` naming).
pub(crate) mod graph_io;
pub mod library;
pub mod modify;
pub mod platform;
pub mod platform_catalogue;
pub mod platform_history;
pub mod platform_write;
pub mod subsystems;

/// The generic actor trait comes from `spire-actor`; tool metadata and the
/// shared build types live in `spire-core` (`spire_core::actors`,
/// `spire_core::build_types`), while the platform concept (cross-compilation
/// targets + their boards) lives here in [`platform`].
pub use spire_core::actors::{Actor, ToolInfo};

/// Test-only lock serializing in-process tests that publish to the process-global catalogue
/// snapshot (`Platform::publish_catalogue`, which `Platform::from_registry` reads).
/// Acquire it for the duration of any test that publishes a catalogue or depends on one.
///
/// Take it **tolerantly** — `lock().unwrap_or_else(|poisoned| poisoned.into_inner())`, not
/// `lock().unwrap()` — because a plain `unwrap` keeps a failure expensive: the first test to panic
/// while holding the lock poisons it, and every later taker then panics with "PoisonError" instead
/// of its own assertion. That turns one real failure into a wall of unrelated ones, which is what
/// happened when this lock was first shared by three modules' tests.
#[doc(hidden)]
pub static PLATFORM_CATALOGUE_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Publish a catalogue for the duration of one test and put back what was there before.
///
/// The snapshot is a process-global and `cargo test` runs a binary's tests in parallel: a test that
/// leaves its own catalogue behind makes every later lookup in the binary answer with it. Hold
/// [`PLATFORM_CATALOGUE_TEST_LOCK`] around this and the assertions that read it.
#[cfg(test)]
pub(crate) struct CatalogueGuard {
    previous: Option<Vec<crate::platform::Platform>>,
}

#[cfg(test)]
impl CatalogueGuard {
    pub(crate) fn publish(catalogue: Vec<crate::platform::Platform>) -> Self {
        let previous = crate::platform::Platform::catalogue_snapshot();
        crate::platform::Platform::publish_catalogue(catalogue);
        Self { previous }
    }
}

#[cfg(test)]
impl Drop for CatalogueGuard {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(catalogue) => crate::platform::Platform::publish_catalogue(catalogue),
            None => crate::platform::Platform::clear_catalogue(),
        }
    }
}

pub mod capabilities;
pub mod capability_overlay;
pub mod capability_vocabulary;
