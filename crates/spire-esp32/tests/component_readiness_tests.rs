// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! **The library-readiness gate**, as a standing property of the tree.
//!
//! A unit of an application is compiled against the library: its header includes a component's
//! header, its source calls what that header declares, and its own host test is built beside that
//! component's seam. An unfinished library component therefore fails a consumer fill in a way no
//! compiler error names — a missing include is a configure failure, a missing seam a link failure, a
//! test with no `CMakeLists.txt` no test at all — and the run is rolled back with nothing said.
//!
//! `idf_component_edit` now refuses such a unit before it writes a file
//! (`subsystems::project::component_readiness`). This file is the other half: the **properties** that
//! keep the gate honest as the library grows.
//!
//! * the bundled library is **complete enough to fill against** — every component the tool can fill
//!   has a contract, a header, a seam when it is a driver, and a host test. That is the assertion the
//!   gate exists to make, and it is made over the real `idf/` tree rather than over a fixture,
//!   because the tree is what a consumer is built against;
//! * a design's `uses` resolves to **library components only** — a board part and a registry
//!   dependency are not directories this library is missing, and a gate that named them would refuse
//!   every application that has one;
//! * one incomplete dependency **stops the unit by name**, with the file it is missing and the order
//!   to fix them in, and without mentioning the complete ones beside it.

use std::path::Path;

use spire_esp32::build::application_spec::{self, parse_composition};
use spire_esp32::build::idf_projects::{component_kind_line, editable_components, ComponentKind};
use spire_esp32::library::library_root;
use spire_esp32::subsystems::project::component_readiness::{
    refusal, tree_gaps, unit_gaps, CONTRACT_FILE,
};

/// Write `components/<name>/<path>` for each entry — a library tree a test can take one file out of.
fn write_component(root: &Path, name: &str, files: &[(String, String)]) {
    let dir = root.join("components").join(name);
    for (path, contents) in files {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("the directory");
        std::fs::write(path, contents).expect("the file");
    }
}

/// The files a complete **driver** has. Small on purpose: the gate asks whether each piece is there,
/// not what is in it, so a fixture that stated more would be testing something else.
fn complete_driver(name: &str) -> Vec<(String, String)> {
    vec![
        (
            "CMakeLists.txt".to_string(),
            format!("{}\n", component_kind_line(ComponentKind::Driver)),
        ),
        (
            CONTRACT_FILE.to_string(),
            format!("name: {name}\nkind: driver\ndescription: 'a part, read over I2C.'\n"),
        ),
        (
            format!("include/{name}.hpp"),
            "// the contract\n".to_string(),
        ),
        (
            format!("test/{name}_bus.hpp"),
            "// the fake bus\n".to_string(),
        ),
        (
            "test/CMakeLists.txt".to_string(),
            "project(t)\n".to_string(),
        ),
    ]
}

/// The design these tests ask about, parsed and **checked**: two library drivers, a stub the design
/// asks to be written, a part of the board, a registry dependency and a peer. It validates, which is
/// asserted, so the fixtures cannot quietly drift into a composition no fill would ever be handed.
fn design() -> application_spec::ApplicationSpec {
    let design = parse_composition(DESIGN).expect("the test design parses");
    application_spec::validate(&design).expect("the test design holds together");
    design
}

fn unit<'a>(design: &'a application_spec::ApplicationSpec, id: &str) -> &'a application_spec::Unit {
    design
        .units
        .iter()
        .find(|unit| unit.id == id)
        .unwrap_or_else(|| panic!("the design has a '{id}' unit"))
}

/// **The bundled library is complete enough to fill against**, component by component.
///
/// The gate refuses an application unit whose library dependency is unfinished, so this is the other
/// side of that bargain: over the real `idf/` tree, no component the tool can fill is unfinished. A
/// component added without its seam or its host test fails here — on the machine that has the tree —
/// rather than in a consumer's rolled-back fill three days later.
#[test]
fn the_bundled_library_is_complete_enough_to_fill_against() {
    let root = library_root();
    let components = editable_components(&root);
    assert!(
        components.iter().any(|name| name == "sps30"),
        "the library is where this test thinks it is: {root:?} holds {components:?}"
    );

    let mut problems = Vec::new();
    for name in &components {
        for gap in tree_gaps(&root, name) {
            problems.push(format!("components/{name}: {gap}"));
        }
    }
    assert!(
        problems.is_empty(),
        "the bundled library is not complete enough to fill against:\n  - {}",
        problems.join("\n  - ")
    );
}

/// **A `uses` resolves the way the design does.** The sampler reaches two library drivers, a part of
/// the board and a registry dependency — and only the first two are directories this library is
/// supposed to hold. A gate that asked about the rest would refuse every real application.
#[test]
fn a_unit_is_asked_about_the_library_components_it_uses_and_nothing_else() {
    let design = design();
    let library = tempfile::tempdir().expect("a temp dir");
    write_component(library.path(), "sps30", &complete_driver("sps30"));
    write_component(library.path(), "sht20", &complete_driver("sht20"));

    let gaps = unit_gaps(&design, unit(&design, "sampler"), library.path());

    assert_eq!(
        gaps,
        Vec::new(),
        "sps30 and sht20 are complete; rtc is the board's and radio is the registry's"
    );
}

/// **One unfinished dependency stops the unit, by name.** The seam is the piece that started this, so
/// it is the piece the test removes: the refusal has to say which component, which file, and what to
/// do — and must not bury that in the components that are fine.
#[test]
fn an_incomplete_seam_stops_the_unit_and_is_named() {
    let design = design();
    let library = tempfile::tempdir().expect("a temp dir");
    write_component(library.path(), "sps30", &complete_driver("sps30"));
    let no_seam: Vec<(String, String)> = complete_driver("sht20")
        .into_iter()
        .filter(|(path, _)| path != "test/sht20_bus.hpp")
        .collect();
    write_component(library.path(), "sht20", &no_seam);

    let gaps = unit_gaps(&design, unit(&design, "sampler"), library.path());

    assert_eq!(gaps.len(), 1, "{gaps:?}");
    assert_eq!(gaps[0].component, "sht20");
    assert!(
        gaps[0]
            .missing
            .iter()
            .any(|gap| gap.contains("test/sht20_bus.hpp")),
        "the file that is not there is the gap: {gaps:?}"
    );

    let refusal = refusal("sampler", &gaps);
    assert!(refusal.contains("components/sampler"), "{refusal}");
    assert!(refusal.contains("`sht20`"), "{refusal}");
    assert!(refusal.contains("test/sht20_bus.hpp"), "{refusal}");
    assert!(
        !refusal.contains("sps30"),
        "the complete dependency is not named: {refusal}"
    );
    assert!(
        refusal.contains("`idf_component_edit` on the library component"),
        "the refusal says what to do, in order: {refusal}"
    );
}

/// **A component the design asks to be written is asked about too.** `sd_card` is `source: stub`: the
/// design says the library will have it, so a library that does not is exactly the disagreement the
/// gate exists to catch — and the answer names the directory rather than blaming the design.
#[test]
fn a_component_the_design_asks_to_be_written_is_asked_about() {
    let design = design();
    let library = tempfile::tempdir().expect("a temp dir");
    std::fs::create_dir_all(library.path().join("components")).expect("components/");

    let gaps = unit_gaps(&design, unit(&design, "storage"), library.path());

    assert_eq!(gaps.len(), 1, "{gaps:?}");
    assert_eq!(gaps[0].component, "sd_card");
    assert!(
        gaps[0].missing[0].contains("no components/sd_card"),
        "{gaps:?}"
    );
}

/// The **test design**, in the structure a person writes one: two library drivers, a stub the design asks
/// to be written, a part of the board, a registry dependency, and the actors that reach them — every
/// way a `uses` can resolve, so one test can pin all of them.
const DESIGN: &str = r#"
framework: actors
justification: a reading on a timer — command/event driven at a human timescale
board:
  chip: esp32s3
  bsp: m5stack_core_s3
  hal: m5unified
resources:
- name: sps30
  roles: [sensing.particulate]
  via: library
  bus: i2c
  address: '0x69'
- name: sht20
  roles: [sensing.temperature, sensing.humidity]
  via: library
  bus: i2c
  address: '0x40'
- name: sd_card
  roles: [storage.sd]
  via: library
  bus: sdmmc
- name: rtc
  roles: [timekeeping.rtc]
  via: board
- name: radio
  roles: [radio.bluetooth]
  via: published
  bus: sdio
messages:
- id: tick
units:
- id: sps30
  kind: component
  role: driver
  source: existing
  bus: i2c
- id: sht20
  kind: component
  role: driver
  source: existing
  bus: i2c
- id: sd_card
  kind: component
  role: driver
  source: stub
  bus: sdmmc
- id: radio
  kind: component
  role: driver
  source: published
  registry: espressif/esp_hosted
- id: sampler
  kind: actor
  message: tick
  uses: [sps30, sht20, rtc, radio]
  sends_to: [view]
- id: storage
  kind: actor
  message: tick
  uses: [sd_card]
  sends_to: [view]
- id: view
  kind: actor
  message: tick
  sends_to: []
wiring:
- view -> sampler
- view -> storage
"#;
