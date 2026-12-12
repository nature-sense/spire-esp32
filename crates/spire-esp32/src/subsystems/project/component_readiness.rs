// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! **Whether a library component is complete enough to be filled against** — the gate that stops a
//! consumer being written before its library.
//!
//! A unit of an application is not written from a datasheet. It is written from the design, and it is
//! *compiled against the library*: its header includes a component's header, its source calls what
//! that header declares, and its host test is built beside that component's seam. So an unfinished
//! library component is not only a fact about the library — it is a fact about every unit that
//! `uses` it, discovered late and as a failure several files away from its cause.
//!
//! That is how it was in fact discovered. A consumer fill wrote its files, the host test did not
//! build, **no compiler error named a file**, and every file was rolled back byte-for-byte: the tree
//! was exactly as it had been, and the run had failed for a reason nothing in its output named. The
//! mechanism is worth stating, because the gate is structured by it — a missing piece of scaffolding is
//! **not a compiler error at all**:
//!
//! * a target whose header is not there is a *configure* failure (`cmake` cannot resolve the
//!   include), and configuration output has no `path:line:col: error` in it;
//! * a seam that is not there is a *link* failure in the test binary, which names a symbol rather
//!   than a file;
//! * a test with no `CMakeLists.txt` is not a failure at all — there is no `ctest` target, so the
//!   gate has nothing to run and says so in a sentence about the build rather than about a file.
//!
//! None of those three is counted by the modify spine, which reads `path:line:col: error` out of a
//! compiler's own output. So this module answers one question, **before any code is generated**:
//! what is `components/<name>` missing? [`tree_gaps`] asks it of one component, [`unit_gaps`] of
//! every library component a design's unit reaches, and [`refusal`] turns the answer into the
//! sentence a person gets instead of a rolled-back run.
//!
//! # The four things a component needs
//!
//! Each of them is a file another component or another leg reads, which is why a missing one is
//! discovered somewhere else:
//!
//! 1. **a contract** — `SPIRE.component.yaml` saying more than the manifest: prose, an invariant, a
//!    device, a role or a fact. A name and a kind are what a directory states; the contract is what
//!    a fill writes, and its absence is what "this component was never filled" looks like from the
//!    tree;
//! 2. **a header** — `include/<ident>.hpp`, the one file a consumer `#include`s;
//! 3. **a seam, when it is a driver** — `test/<ident>_bus.hpp`, the fake bus its own host test
//!    stands the device in with. A driver without one has a test that cannot be written, and a
//!    consumer that cannot be checked without the part in hand;
//! 4. **a host test** — `test/CMakeLists.txt`, without which the component has no `ctest` target, so
//!    nothing about it is checked on this machine.
//!
//! # The tree, and only the tree
//!
//! This reads files, not the graph, and that is deliberate on two counts. The compiler sees the
//! tree, so the tree is the honest subject: a record that says `Filled` over a directory with no
//! header is a component a consumer still cannot be built against. And a gate that had to open a
//! store to answer would be a gate a caller without one could not run — this one is a pure function
//! of a path, which is what lets a preflight ask it without an actor, an await or a handle.
//!
//! `SPIRE.component.yaml` is the *rendered copy* of the component's record, so reading it here is
//! reading the record the tree carries rather than a second opinion about it.
//!
//! # What is deliberately not here
//!
//! Building and running each dependency's host test. That is the component's **own** gate — the run
//! `idf_component_edit` makes when the component itself is filled — and asking it again here would
//! make one refusal wait minutes for a `cmake` it is not about. This asks whether there is something
//! to build against and something to run; whether that build passes is the library's business, and
//! the consumer's own host test is what proves it in the end.

use std::path::Path;

use serde::Serialize;

use crate::build::application_spec::{ApplicationSpec, ResourceVia, Unit, UnitKind, UnitSource};
use crate::build::idf_projects::{component_kind, ident_of, ComponentKind};

/// The **rendered copy** of a component's record — the file the tree carries, and what this reads.
pub const CONTRACT_FILE: &str = "SPIRE.component.yaml";

/// One library component, and the pieces of it that are not there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LibraryGap {
    /// The component, by the name a design's `uses` speaks.
    pub component: String,
    /// What it is missing, each entry a sentence that names the file. Never empty: a component with
    /// nothing missing is not a gap, and a caller only ever holds the ones that are.
    pub missing: Vec<String>,
}

/// **What `components/<name>` is missing**, in the order a consumer would trip over it.
///
/// Empty means the component is complete enough to be written against. An empty answer for a
/// component that **is not there** would be the worst answer this could give — a consumer built
/// against nothing would read as a consumer with no dependencies — so a directory with no manifest
/// is the first gap and the walk stops there: there is nothing else to say about it.
///
/// The kind decides whether a seam is looked for, and a manifest that states **no** kind is a gap of
/// its own: `implied_component_spec` refuses such a component by name, so no fill can ever complete
/// it and no reader can tell a driver from a library.
///
/// A **framework** component is shipped complete and is not a fill target, so its structure is not this
/// question's; [`unit_gaps`] does not ask it of one.
pub fn tree_gaps(library_root: &Path, name: &str) -> Vec<String> {
    let ident = ident_of(name);
    let dir = library_root.join("components").join(&ident);
    if !dir.join("CMakeLists.txt").is_file() {
        return vec![format!(
            "there is no components/{ident} in the library — nothing to include and nothing to link"
        )];
    }

    let mut missing = Vec::new();

    // The **contract**: what somebody said the component is *for*. The manifest already states a name
    // and a kind, so a record that repeats only those is a decision that decided nothing — the same
    // question `ComponentSpec::has_contract` asks of the stored spec, asked here of the copy the tree
    // carries.
    match std::fs::read_to_string(dir.join(CONTRACT_FILE)) {
        Err(_) => missing.push(format!(
            "it has no contract (`components/{ident}/{CONTRACT_FILE}` is absent), so nothing has said \
             what it is for"
        )),
        Ok(text) => match serde_yaml::from_str::<serde_yaml::Value>(&text) {
            Err(e) => missing.push(format!(
                "its `{CONTRACT_FILE}` does not parse ({e}), so its record cannot be read back"
            )),
            Ok(doc) if !states_a_contract(&doc) => missing.push(format!(
                "its `{CONTRACT_FILE}` says nothing beyond its name and kind — the fill it was \
                 created for never happened"
            )),
            Ok(_) => {}
        },
    }

    // The **header**: the one file a consumer includes, and the contract its own source and test are
    // written against. A component with no header cannot be used by name at all.
    if !dir.join(format!("include/{ident}.hpp")).is_file() {
        missing.push(format!(
            "it has no header (`components/{ident}/include/{ident}.hpp` is absent), so a consumer has \
             nothing to `#include`"
        ));
    }

    match component_kind(library_root, &ident) {
        None => missing.push(format!(
            "its `components/{ident}/CMakeLists.txt` states no kind (`SPIRE_COMPONENT_KIND`), so no \
             fill can read it back and nothing can tell a driver from a library"
        )),
        // The **seam**: the fake bus its own host test stands the device in with, and the file a
        // consumer's test would reach for to stand one in too.
        Some(ComponentKind::Driver) if !dir.join(format!("test/{ident}_bus.hpp")).is_file() => {
            missing.push(format!(
                "it has no bus seam (`components/{ident}/test/{ident}_bus.hpp` is absent), so its own \
                 host test cannot stand in for the device"
            ))
        }
        Some(_) => {}
    }

    // The **host test** itself: `test/CMakeLists.txt` is what gives the component a `ctest` target, so
    // without it nothing about this component is checked on this machine.
    if !dir.join("test/CMakeLists.txt").is_file() {
        missing.push(format!(
            "it has no host test (`components/{ident}/test/CMakeLists.txt` is absent), so nothing \
             about it is checked on this machine"
        ));
    }

    missing
}

/// Does a rendered record say anything the manifest cannot?
///
/// The same five fields `ComponentSpec::has_contract` counts — prose, invariant, device, role, fact —
/// read off the **rendered copy** rather than the stored spec, because that copy is what is on disk.
/// Kept in step with it by the test that fills a component from a blank record and sees the gap.
fn states_a_contract(doc: &serde_yaml::Value) -> bool {
    let word = |key: &str| {
        doc.get(key)
            .and_then(serde_yaml::Value::as_str)
            .is_some_and(|text| !text.trim().is_empty())
    };
    let list = |key: &str| {
        doc.get(key)
            .and_then(serde_yaml::Value::as_sequence)
            .is_some_and(|items| !items.is_empty())
    };
    word("description")
        || list("invariants")
        || doc.get("device").is_some_and(|device| !device.is_null())
        || list("provides")
        || list("facts")
}

/// **The library components a unit of this design reaches, and what each one is missing.**
///
/// The resolution is the design's own, and it is the part that is easy to get wrong: a `uses` names
/// either a **unit** of the composition or a **resource** it declares, and only some of those are
/// library components at all.
///
/// * a **published** unit or resource is a managed dependency — the application's manifest resolves
///   it, so the library neither holds nor writes it and there is nothing here to be incomplete;
/// * a **board** resource is a part of the board, which has no component at all;
/// * a unit that is not a component is a peer reached through the wiring, not something this unit is
///   built against — `validate` refuses such a `uses` outright, so this is a branch a *checked*
///   design cannot take, kept because this function is handed a spec rather than a verdict;
/// * everything else — an `existing` or `stub` component unit, a `via: library` resource — is a
///   directory in the library, and that is what is asked about.
///
/// A name the design resolves to nothing is skipped rather than reported: `validate` refuses such a
/// `uses` by name, and a design that reaches here has already passed it, so inventing a gap for one
/// would be this module answering a question that is not its own.
///
/// Empty is the ordinary answer, and the only one a fill should ever see.
pub fn unit_gaps(design: &ApplicationSpec, unit: &Unit, library_root: &Path) -> Vec<LibraryGap> {
    let mut gaps = Vec::new();
    let mut seen: Vec<&str> = Vec::new();
    for used in &unit.uses {
        let Some(component) = library_component_named(design, used) else {
            continue;
        };
        // One component named twice is one directory to look at, and one line in the refusal.
        if seen.contains(&component) {
            continue;
        }
        seen.push(component);
        let missing = tree_gaps(library_root, component);
        if !missing.is_empty() {
            gaps.push(LibraryGap {
                component: component.to_string(),
                missing,
            });
        }
    }
    gaps
}

/// The **library component** a `uses` entry names, or `None` when it names something the library does
/// not hold.
///
/// A unit wins over a resource when a design has both under one name — the ordinary case for a part
/// the design adds, since a resource and the driver that drives it share the word. That is also why
/// the two branches agree: a `source: existing`/`stub` unit and a `via: library` resource of one name
/// both point at `components/<name>`.
fn library_component_named<'a>(design: &'a ApplicationSpec, used: &str) -> Option<&'a str> {
    if let Some(unit) = design.units.iter().find(|unit| unit.id == used) {
        return match unit.kind {
            UnitKind::Component if unit.source != Some(UnitSource::Published) => {
                Some(unit.id.as_str())
            }
            _ => None,
        };
    }
    let resource = design
        .resources
        .iter()
        .find(|resource| resource.name == used)?;
    match resource.via {
        Some(ResourceVia::Library) => Some(resource.name.as_str()),
        Some(ResourceVia::Board | ResourceVia::Published) | None => None,
    }
}

/// **The refusal a fill gets instead of writing files it cannot keep.**
///
/// One line per component, naming the piece of it that is not there, and then what to do about it.
/// The failure this replaces named nothing at all — a host test that did not build, no compiler error
/// naming a file, every file rolled back — so a person who had to hunt for the cause of that run had
/// been told nothing. This says which component, which file, and in what order to fix them.
pub fn refusal(unit: &str, gaps: &[LibraryGap]) -> String {
    let detail = gaps
        .iter()
        .map(|gap| format!("  - `{}`: {}", gap.component, gap.missing.join("; ")))
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "components/{unit} cannot be written yet: it is built against a library that is not \
         complete.\n{detail}\n\nFill each of those first — `idf_component_edit` on the library \
         component, until its own host test is green — and then write this unit. Written now, its \
         test would not build, no compiler error would name a file, and every file would be rolled \
         back."
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build::idf_projects::component_kind_line;

    /// The files a complete **driver** has, as `(relative path, contents)` — the fixture a test
    /// removes one line from, to see that one thing named and nothing else.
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

    fn without(files: Vec<(String, String)>, path: &str) -> Vec<(String, String)> {
        files
            .into_iter()
            .filter(|(candidate, _)| candidate != path)
            .collect()
    }

    fn with(files: Vec<(String, String)>, path: &str, contents: &str) -> Vec<(String, String)> {
        files
            .into_iter()
            .map(|(candidate, text)| {
                if candidate == path {
                    (candidate, contents.to_string())
                } else {
                    (candidate, text)
                }
            })
            .collect()
    }

    /// A library tree holding `files` for one component, and the gaps that tree reports.
    fn gaps_of(files: &[(String, String)], name: &str) -> Vec<String> {
        let root = tempfile::tempdir().expect("a temp dir");
        let dir = root.path().join("components").join(name);
        for (path, contents) in files {
            let path = dir.join(path);
            std::fs::create_dir_all(path.parent().expect("a parent")).expect("the directory");
            std::fs::write(path, contents).expect("the file");
        }
        tree_gaps(root.path(), name)
    }

    /// **A complete component has no gaps**, so the gate can say yes as well as no — a predicate that
    /// only ever complained would refuse everything.
    #[test]
    fn a_complete_driver_has_nothing_missing() {
        assert_eq!(
            gaps_of(&complete_driver("sps30"), "sps30"),
            Vec::<String>::new()
        );
    }

    /// The **seam** is the case that started this: a driver whose host test has no fake bus to stand
    /// the device in with, named by the file that is not there.
    #[test]
    fn a_driver_with_no_seam_is_named_by_the_file_that_is_missing() {
        let files = without(complete_driver("sps30"), "test/sps30_bus.hpp");
        let gaps = gaps_of(&files, "sps30");
        assert_eq!(gaps.len(), 1, "{gaps:?}");
        assert!(gaps[0].contains("bus seam"), "{}", gaps[0]);
        assert!(gaps[0].contains("test/sps30_bus.hpp"), "{}", gaps[0]);
    }

    /// A **library** owns no device, so it has no seam to be missing — the same walk must not demand
    /// one, or every algorithm in the library would be refused forever.
    #[test]
    fn a_library_is_not_asked_for_a_seam() {
        let library = format!("{}\n", component_kind_line(ComponentKind::Library));
        let files = with(
            complete_driver("rolling_average"),
            "CMakeLists.txt",
            &library,
        );
        let files = without(files, "test/rolling_average_bus.hpp");
        assert_eq!(gaps_of(&files, "rolling_average"), Vec::<String>::new());
    }

    /// **A header is what a consumer includes**, so its absence is the one gap no other file makes up
    /// for.
    #[test]
    fn a_component_with_no_header_is_named() {
        let files = without(complete_driver("sps30"), "include/sps30.hpp");
        let gaps = gaps_of(&files, "sps30");
        assert_eq!(gaps.len(), 1, "{gaps:?}");
        assert!(gaps[0].contains("include/sps30.hpp"), "{}", gaps[0]);
    }

    /// **A record that repeats the manifest is not a contract.** A backfilled stub is stored and
    /// ratified and still says nothing, which is exactly the state a consumer must not be written
    /// into: the component exists and nobody has said what it is for.
    #[test]
    fn a_record_that_says_nothing_beyond_its_name_and_kind_is_a_gap() {
        let files = with(
            complete_driver("sps30"),
            CONTRACT_FILE,
            "name: sps30\nkind: driver\n",
        );
        let gaps = gaps_of(&files, "sps30");
        assert_eq!(gaps.len(), 1, "{gaps:?}");
        assert!(
            gaps[0].contains("nothing beyond its name and kind"),
            "{}",
            gaps[0]
        );
    }

    /// The contract is read as **the five fields** `has_contract` counts, and any one of them is
    /// enough: a record with no prose but an invariant, a device, a role or a fact has been filled.
    #[test]
    fn any_one_of_the_contract_fields_is_enough() {
        for contract in [
            "name: sps30\nkind: driver\ninvariants:\n- a failed checksum is a reading\n",
            "name: sps30\nkind: driver\ndevice:\n  part: sps30\n  bus: i2c\n",
            "name: sps30\nkind: driver\nprovides:\n- sensing.particulate\n",
            "name: sps30\nkind: driver\nfacts:\n- corpus: device-facts\n  source: sps30.md\n",
        ] {
            let files = with(complete_driver("sps30"), CONTRACT_FILE, contract);
            assert_eq!(
                gaps_of(&files, "sps30"),
                Vec::<String>::new(),
                "the record states a contract: {contract}"
            );
        }
    }

    /// A contract that does not parse is named as **that**: a broken record and an absent one are
    /// different failures, and a person fixing it needs to know which one they have.
    #[test]
    fn a_record_that_does_not_parse_is_named_as_such() {
        let files = with(complete_driver("sps30"), CONTRACT_FILE, "name: [unclosed\n");
        let gaps = gaps_of(&files, "sps30");
        assert_eq!(gaps.len(), 1, "{gaps:?}");
        assert!(gaps[0].contains("does not parse"), "{}", gaps[0]);
    }

    /// A component that is **not there** is one gap, not four: a walk that went on to look for a
    /// header inside a directory that does not exist would name files that could never be there.
    #[test]
    fn a_component_the_library_does_not_have_is_one_gap() {
        let root = tempfile::tempdir().expect("a temp dir");
        std::fs::create_dir_all(root.path().join("components")).expect("components/");
        let gaps = tree_gaps(root.path(), "sps30");
        assert_eq!(gaps.len(), 1, "{gaps:?}");
        assert!(
            gaps[0].contains("no components/sps30 in the library"),
            "{}",
            gaps[0]
        );
    }

    /// A manifest that states no kind is a gap of its own: the fill that would complete the component
    /// cannot read it back, so nothing downstream can be told what it is.
    #[test]
    fn a_manifest_that_states_no_kind_is_a_gap() {
        let files = with(
            complete_driver("sps30"),
            "CMakeLists.txt",
            "idf_component_register()\n",
        );
        let gaps = gaps_of(&files, "sps30");
        assert!(
            gaps.iter().any(|gap| gap.contains("states no kind")),
            "{gaps:?}"
        );
    }
}
