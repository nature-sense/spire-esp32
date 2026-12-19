// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! **A spec is a provenance record, and a record that cannot be followed is a lie.**
//!
//! Every shipped `components/*/SPIRE.component.yaml` states what the component is, what it must keep
//! true, and — for a driver — the part its protocol comes from and the documents it stood on. The
//! graph is what the app reads; the file is what a person opens and what the tree carries, so it is
//! checked here against the tree itself: the directory it ships in, the kind its own
//! `CMakeLists.txt` declares, and the `device-facts` corpus.
//!
//! The device-facts rule is the one with a history. An embedding of a bare part number carries almost
//! no signal, so retrieval answered `axp2101` with `bmi270.md` and `ili9342` with `gt911.md`, and those
//! neighbours were recorded into the specs before the seam promoted the part's own document. A spec
//! that keeps such a fact is a component whose protocol would be another device's ever after — which
//! is why the rule lives in [`document_is_the_parts_own`] at retrieval time and is checked again here
//! at the record, where it can no longer change.

mod common;

use std::path::{Path, PathBuf};

use serde_yaml::Value;
use spire_esp32::build::idf_projects::{self, ComponentKind};
use spire_esp32::subsystems::project::{
    component_persist, component_provenance, component_rows, component_spec,
};

const SPEC_FILE: &str = "SPIRE.component.yaml";

/// Every way the spec at `spec_path` disagrees with the tree under `root`, as sentences a person can
/// act on. Empty means the record can be followed.
///
/// Split out from the walk so the refusals can be **proven** with planted specs, the way the mutation
/// tests prove the component gate: a check that only ever sees good input is indistinguishable from no
/// check at all.
fn problems_with(root: &Path, spec_path: &Path) -> Vec<String> {
    let mut problems = Vec::new();
    let Some(directory) = spec_path.parent() else {
        return vec!["has no directory".to_string()];
    };
    let ident = directory
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let text = match std::fs::read_to_string(spec_path) {
        Ok(text) => text,
        Err(e) => return vec![format!("cannot be read: {e}")],
    };
    let doc: Value = match serde_yaml::from_str(&text) {
        Ok(doc) => doc,
        Err(e) => return vec![format!("is not YAML: {e}")],
    };

    // The name is how every other leg finds the component, and the directory is where the door writes.
    let name = doc
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    if name.is_empty() {
        problems.push("states no name".to_string());
    } else if name != ident {
        problems.push(format!("names '{name}', but ships in components/{ident}"));
    }

    // Everything else is the core's one rule, and it is deliberately *not* restated here: the same
    // `provenance_problems` answers `idf_component_audit` and `idf_component_repair`, so the file CI
    // checks and the record a person repairs cannot drift apart.
    match component_spec::parse_yaml(&text) {
        Ok(spec) => problems.extend(component_provenance::provenance_problems(root, &spec)),
        // A copy that does not parse is a record nobody can follow, which is the finding — not a
        // reason to stop the walk with one component's problem standing for every other's.
        Err(e) => problems.push(format!("is not a component spec: {e}")),
    }

    problems
}

/// The specs the tree ships, in a stable order (a report that depends on readdir order is not a
/// report).
fn shipped_specs(root: &Path) -> Vec<PathBuf> {
    let mut specs: Vec<PathBuf> = std::fs::read_dir(root.join("components"))
        .expect("the library has a components/ directory")
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            let spec = path.join(SPEC_FILE);
            (path.is_dir() && spec.is_file()).then_some(spec)
        })
        .collect();
    specs.sort();
    specs
}

/// **Every shipped spec can be followed**: it names its own directory, agrees with its manifest, and
/// every document it records is one this part owns and this build ships.
#[test]
fn every_shipped_component_spec_resolves_to_its_own_part() {
    let root = common::idf_root();
    let specs = shipped_specs(&root);
    assert!(
        specs.len() >= 10,
        "the walk found {} specs under {} — it is not finding the library",
        specs.len(),
        root.join("components").display()
    );

    let mut problems = Vec::new();
    for spec in &specs {
        for problem in problems_with(&root, spec) {
            let shown = spec.strip_prefix(&root).unwrap_or(spec);
            problems.push(format!("{}: {problem}", shown.display()));
        }
    }
    assert!(
        problems.is_empty(),
        "the shipped component specs disagree with the tree:\n  {}",
        problems.join("\n  ")
    );
}

/// **The check refuses the records that matter** — proven on planted specs, because a checker that has
/// only ever seen good input cannot be told apart from one that checks nothing.
#[test]
fn the_spec_check_refuses_a_record_that_cannot_be_followed() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for (ident, kind) in [
        ("sps30", ComponentKind::Driver),
        ("acme1", ComponentKind::Driver),
        ("rolling_average", ComponentKind::Library),
    ] {
        let dir = root.join("components").join(ident);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("CMakeLists.txt"),
            format!("{}\n", idf_projects::component_kind_line(kind)),
        )
        .unwrap();
    }

    let check = |ident: &str, body: &str| -> Vec<String> {
        let path = root.join("components").join(ident).join(SPEC_FILE);
        std::fs::write(&path, body).unwrap();
        problems_with(root, &path)
    };

    // The control: a record that can be followed is accepted, so the refusals below are not merely a
    // checker that complains about everything.
    let accepted = check(
        "sps30",
        "\
name: sps30
kind: driver
device:
  part: sps30
  bus: i2c
facts:
- corpus: device-facts
  source: sps30.md
",
    );
    assert!(accepted.is_empty(), "{accepted:?}");

    // The historical bug: this part's spec standing on the neighbour's document.
    let neighbour = check(
        "sps30",
        "\
name: sps30
kind: driver
device:
  part: sps30
  bus: i2c
facts:
- corpus: device-facts
  source: sht20.md
",
    );
    assert!(
        neighbour
            .iter()
            .any(|p| p.contains("another part's document")),
        "{neighbour:?}"
    );

    // A part with no shipped document: the record names a file nothing can produce.
    let unshipped = check(
        "acme1",
        "\
name: acme1
kind: driver
device:
  part: acme1
  bus: i2c
facts:
- corpus: device-facts
  source: acme1.md
",
    );
    assert!(
        unshipped
            .iter()
            .any(|p| p.contains("the corpus ships no such document")),
        "{unshipped:?}"
    );

    // A driver that records nothing: the audit would have no bytes to stand on.
    let undocumented = check(
        "sps30",
        "\
name: sps30
kind: driver
device:
  part: sps30
  bus: i2c
",
    );
    assert!(
        undocumented
            .iter()
            .any(|p| p.contains("records no device-facts document of its own")),
        "{undocumented:?}"
    );

    // A library that names a device is a device it never touches.
    let library_with_device = check(
        "rolling_average",
        "\
name: rolling_average
kind: library
device:
  part: sps30
  bus: i2c
",
    );
    assert!(
        library_with_device.iter().any(|p| p.contains("has none")),
        "{library_with_device:?}"
    );

    // A spec whose kind disagrees with the manifest describes a different component.
    let wrong_kind = check(
        "rolling_average",
        "\
name: rolling_average
kind: driver
",
    );
    assert!(
        wrong_kind
            .iter()
            .any(|p| p.contains("CMakeLists.txt states")),
        "{wrong_kind:?}"
    );

    // A fact that names nothing is not a record of anything.
    let empty_fact = check(
        "sps30",
        "\
name: sps30
kind: driver
device:
  part: sps30
  bus: i2c
facts:
- corpus: ''
  source: sps30.md
",
    );
    assert!(
        empty_fact
            .iter()
            .any(|p| p.contains("names no corpus or no document")),
        "{empty_fact:?}"
    );

    // A second corpus beside the part's own document: `device-facts` is keyed by part, so the page
    // that is not the part's own is another device's protocol kept as this one's.
    let beside = check(
        "sps30",
        "\
name: sps30
kind: driver
device:
  part: sps30
  bus: i2c
facts:
- corpus: device-facts
  source: sps30.md
- corpus: esp-idf-lib
  source: sht20
",
    );
    assert!(
        beside.iter().any(|p| p.contains("beside 'sps30.md'")),
        "a corpus beside the part's own page has to be refused: {beside:?}"
    );
}

/// **The rendered copy is a lossless projection**: what `render_yaml` writes, `parse_yaml` reads back
/// as the same spec — so a copy is a record of exactly what the graph holds, not a paraphrase of it.
/// Every shipped spec has to be a fixed point of its own projection as well: a file whose fields do
/// not survive a render-then-parse is a file the graph could never have written, and the standing
/// check that compares a stored spec with its copy would report drift on a record nobody touched.
#[test]
fn a_rendered_spec_parses_back_to_the_spec_it_projects() {
    let root = common::idf_root();
    let specs = shipped_specs(&root);
    assert!(
        specs.len() >= 10,
        "the walk found {} specs under {}",
        specs.len(),
        root.join("components").display()
    );

    for path in &specs {
        let text = std::fs::read_to_string(path).expect("a readable copy");
        let spec =
            component_spec::parse_yaml(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let rendered = component_spec::render_yaml(&spec);
        assert_eq!(
            component_spec::parse_yaml(&rendered),
            Ok(spec),
            "{} does not survive its own projection",
            path.display()
        );
    }
}

/// **A copy rendered from the graph's spec agrees with it** — the state every door that stores a spec
/// leaves, and the one the standing check has to accept. Then one field is moved in the copy, and the
/// disagreement is reported in the sentence naming that field: the finding `sd_card` never got.
#[test]
fn a_rendered_copy_agrees_with_the_record_and_a_moved_field_is_reported() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let dir = root.join("components").join("sps30");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("CMakeLists.txt"),
        format!(
            "{}\n",
            idf_projects::component_kind_line(ComponentKind::Driver)
        ),
    )
    .unwrap();

    let mut spec = component_spec::ComponentSpec::new("sps30", ComponentKind::Driver);
    spec.description = "Read PM2.5 from the SPS30 over I2C.".to_string();
    spec.device = Some(component_spec::ComponentDevice {
        part: "sps30".to_string(),
        bus: "i2c".to_string(),
        address: Some("0x69".to_string()),
    });
    spec.facts = vec![component_spec::FactRef {
        corpus: "device-facts".to_string(),
        source: "sps30.md".to_string(),
    }];
    std::fs::write(dir.join(SPEC_FILE), component_spec::render_yaml(&spec)).unwrap();

    assert_eq!(
        component_provenance::record_disagreements(root, "sps30", &spec),
        Vec::<String>::new(),
        "a copy rendered from the record disagrees with nothing"
    );
    assert!(component_provenance::problems(root, "sps30", &spec).is_empty());

    // The fill's prose reaches the graph but not the file — the drift `sd_card` shipped with.
    let mut drifted = spec.clone();
    drifted.description = "Read PM10 from the SPS30.".to_string();
    std::fs::write(dir.join(SPEC_FILE), component_spec::render_yaml(&drifted)).unwrap();

    let reported = component_provenance::record_disagreements(root, "sps30", &spec);
    assert_eq!(reported.len(), 1, "{reported:?}");
    assert!(reported[0].contains("as its description"), "{reported:?}");
}
/// **A shipped copy states exactly what the catalogue states** — the three build requirements
/// (`kconfig`, `seam`, `host_test_requires`) are the catalogue's, not an author's, so a copy that has
/// had them stripped (or that predates them) is a record the build disagrees with, and the first edit
/// that backfills from it would carry the loss into the graph. `state_requirements_on` is a fixed
/// point of every shipped spec: applying it must change nothing. This is the check the `ble` dead end
/// needed — a write re-rendered a stale record over the copy, and nothing compared the two.
#[test]
fn every_shipped_component_spec_states_the_catalogues_requirements() {
    let root = common::idf_root();
    let specs = shipped_specs(&root);
    assert!(
        specs.len() >= 10,
        "the walk found {} specs under {} — it is not finding the library",
        specs.len(),
        root.join("components").display()
    );

    let mut problems = Vec::new();
    for path in &specs {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) => {
                problems.push(format!("{}: cannot be read: {e}", path.display()));
                continue;
            }
        };
        let spec = match component_spec::parse_yaml(&text) {
            Ok(spec) => spec,
            Err(e) => {
                problems.push(format!("{}: {e}", path.display()));
                continue;
            }
        };
        let mut normalized = spec.clone();
        component_rows::state_requirements_on(&mut normalized);
        if normalized != spec {
            problems.push(format!(
                "{}: the copy disagrees with the catalogue's build requirements (kconfig / seam / \
                 host_test_requires) — a write re-rendered a stale record over it",
                path.strip_prefix(&root).unwrap_or(path).display()
            ));
        }
    }
    assert!(
        problems.is_empty(),
        "the shipped specs disagree with the catalogue:\n  {}",
        problems.join("\n  ")
    );
}

/// **A copy that lost its requirements does not seed a record without them** — the regression the
/// `ble` dead end shipped. The first edit backfills from [`component_persist::implied_component_spec`],
/// so a copy that predates the three fields (or had them stripped by an older write) has to arrive
/// carrying the catalogue's own requirements. The read is a projection, not a write: the person's
/// bytes are left exactly as they are on disk.
#[test]
fn an_implied_spec_restates_the_requirements_a_copy_dropped() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let dir = root.join("components").join("ble");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("CMakeLists.txt"),
        format!(
            "{}\n",
            idf_projects::component_kind_line(ComponentKind::Library)
        ),
    )
    .unwrap();

    // The copy as an older write left it: the prose and the invariants, and none of the three
    // requirement fields.
    let stripped = "\
name: ble
kind: library
description: A BLE GATT peripheral.
";
    std::fs::write(dir.join(SPEC_FILE), stripped).unwrap();

    let row = component_rows::row_for("ble").expect("the catalogue describes ble");
    let expected = component_rows::spec_from_row(row);
    // The row has to be a meaningful target: `ble` requires a sdkconfig, a seam and a host-test root.
    assert!(
        !expected.kconfig.is_empty()
            && expected.seam.is_some()
            && !expected.host_test_requires.is_empty(),
        "the ble row states all three requirements: {expected:?}"
    );

    let implied =
        component_persist::implied_component_spec(root, "ble").expect("a spec is implied");
    // The copy is what was read — its own prose survives, and the requirements are the catalogue's.
    assert_eq!(implied.description, "A BLE GATT peripheral.");
    assert_eq!(implied.kconfig, expected.kconfig);
    assert_eq!(implied.seam, expected.seam);
    assert_eq!(implied.host_test_requires, expected.host_test_requires);
    // And the read wrote nothing: the copy is still the person's bytes.
    assert_eq!(
        std::fs::read_to_string(dir.join(SPEC_FILE)).unwrap(),
        stripped,
        "a read is a projection, never a write"
    );
}
