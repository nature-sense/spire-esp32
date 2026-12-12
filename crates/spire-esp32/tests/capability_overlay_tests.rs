// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! **A capability name is a line in a file a person can open** — the phase, through the door a
//! person uses.
//!
//! `platform/validate` is where an authoring person meets the vocabulary: the board they wrote comes
//! back either accepted, or refused with the path that no name knows. This test walks a BMP280 board
//! — a real part, whose `sensing.pressure` the embedded grammar deliberately does not name — through
//! that door **three times**: refused before the overlay exists, accepted once it is installed, and
//! refused again when the very structure the overlay added is given an option it does not list.
//!
//! Refused **first**, which is the ordering that makes the test mean anything: a grammar that already
//! carried `sensing.pressure` would satisfy the middle step alone and prove nothing.
//!
//! A test binary of its own, because `install` writes a **process-global** and the lib's unit tests
//! share one process — the `spire-core` precedent (`tests/capability_overlay_tests.rs` there, and
//! `docs_examples.rs:28`–`31`) is the same reason.

use spire_esp32::actors::platform_tools::{static_handler, vocabulary_reply};
use spire_esp32::capability_overlay;

/// Scopes `$SPIRE_VOCABULARY_FILE` to a fixture and restores it on drop — the structure
/// `platform_reload_tests.rs` uses for the three store directories.
struct VocabularyFileGuard {
    previous: Option<String>,
}

impl VocabularyFileGuard {
    fn set(path: &std::path::Path) -> Self {
        let previous = std::env::var("SPIRE_VOCABULARY_FILE").ok();
        std::env::set_var("SPIRE_VOCABULARY_FILE", path);
        Self { previous }
    }
}

impl Drop for VocabularyFileGuard {
    fn drop(&mut self) {
        match &self.previous {
            Some(value) => std::env::set_var("SPIRE_VOCABULARY_FILE", value),
            None => std::env::remove_var("SPIRE_VOCABULARY_FILE"),
        }
    }
}

/// The board a person with a BMP280 writes: the part's own role, and nothing invented.
const BMP280_BOARD: &str = "id: env-sense\n\
                            name: Environmental sense\n\
                            os: esp-idf\n\
                            devices:\n  \
                            bmp280: { roles: [sensing.pressure], part: BMP280, bus: i2c_internal, \
                            address: \"0x76\" }\n";

/// The overlay the same person writes, in the shorthand the embedded file is written in.
const OVERLAY: &str = "categories:\n  sensing:\n    pressure: { unit: \"enum[kpa, hpa]\" }\n";

/// Validate `yaml` the way a person does — through the `platform/validate` tool handler.
async fn validate(yaml: &str) -> serde_json::Value {
    let handler = static_handler("platform/validate".to_string());
    handler(serde_json::json!({ "yaml": yaml }))
        .await
        .expect("platform/validate replies")
}

/// Whether the `capabilities/vocabulary` envelope — the same reply a refusal echoes — carries `path`.
fn catalogue_has(path: &str) -> bool {
    vocabulary_reply()["categories"]
        .as_array()
        .expect("categories")
        .iter()
        .any(|category| {
            category["capabilities"]
                .as_array()
                .is_some_and(|names| names.iter().any(|name| name == path))
        })
}

#[tokio::test]
async fn a_board_that_needs_a_new_capability_is_refused_and_then_accepted() {
    let tmp = tempfile::tempdir().expect("temp dir");
    let overlay = tmp.path().join("capabilities.yaml");

    // ── 1. Refused, before the file exists ──
    let before = validate(BMP280_BOARD).await;
    assert_eq!(
        before["ok"], false,
        "the name was accepted already: {before}"
    );
    assert!(
        before["refusals"]
            .as_array()
            .expect("refusals")
            .iter()
            .any(|r| r
                .as_str()
                .unwrap_or_default()
                .contains("bmp280 (role sensing.pressure)")),
        "the refusal does not name the path a person has to add: {before}"
    );
    // The echo beside the refusal is the same catalogue the picker shows, and it must not be
    // offering the name the validator just refused — that disagreement is what a second grammar
    // looks like from the outside.
    assert!(
        !catalogue_has("sensing.pressure"),
        "the catalogue offered a name the validator refuses: {before}"
    );

    // ── 2. Installed, and accepted ──
    std::fs::write(&overlay, OVERLAY).expect("write the overlay");
    let _env = VocabularyFileGuard::set(&overlay);
    assert_eq!(capability_overlay::vocabulary_file(), overlay);
    assert_eq!(
        capability_overlay::install_and_report(),
        Ok(capability_overlay::Overlay::Installed)
    );

    let after = validate(BMP280_BOARD).await;
    assert_eq!(after["ok"], true, "the installed name was refused: {after}");
    assert!(
        after["preview"]["devices"]
            .as_array()
            .expect("the seeder's own input carries the device")
            .iter()
            .any(|device| device["roles"]
                .as_array()
                .is_some_and(|roles| roles.iter().any(|role| role == "sensing.pressure"))),
        "the graph would be seeded without the device's role: {after}"
    );
    // One tree, so the picker cannot offer what the validator refuses — and here it offers what the
    // validator accepts.
    assert!(
        catalogue_has("sensing.pressure"),
        "the catalogue does not carry the name the validator now accepts"
    );

    // ── 3. The added structure is enforced as strictly as a shipped one ──
    // `unit` was given an `enum[kpa, hpa]`; `psi` is not an option, and a name a person added is
    // checked by the same validator, against the same shorthand, as `media.display.interface`.
    let wrong_unit = "id: env-sense\n\
                      name: Environmental sense\n\
                      os: esp-idf\n\
                      realized:\n  sensing:\n    pressure: { unit: psi }\n";
    let refused = validate(wrong_unit).await;
    assert_eq!(
        refused["ok"], false,
        "the added structure took an option it does not list: {refused}"
    );
    assert!(
        refused["refusals"]
            .as_array()
            .expect("refusals")
            .iter()
            .any(|r| r
                .as_str()
                .unwrap_or_default()
                .contains("not one of kpa, hpa")),
        "the refusal does not state the options the added structure takes: {refused}"
    );

    // Leave the process as it was found: the embedded grammar, and no variable.
    capability_overlay::install_at(&tmp.path().join("absent.yaml")).expect("restore the floor");
}
