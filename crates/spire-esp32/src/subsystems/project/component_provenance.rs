// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! **Can a component's provenance be followed?** — the one place that answers, and the one repair.
//!
//! A component's `SPIRE.component.yaml` is a *record of where its code came from*: the part its
//! protocol is, and the corpus documents it stood on. A record that cannot be followed is a lie with a
//! git history — `sen66` shipped standing on a neighbour's document, so a fill that read the spec
//! would have written another device's protocol into a driver that compiled and passed its gate.
//! Nothing in the build could notice, because the code was consistent with the record: the *record*
//! was wrong.
//!
//! So the check lives here, once, and both ends of the app call it:
//!
//! - the shipped-spec test (`tests/component_spec_tests.rs`) walks every committed copy, which is what
//!   keeps the library honest on every test run;
//! - `idf_component_audit` / `idf_component_repair` ask the same question of what an installation
//!   actually holds, and fix what can be fixed deterministically;
//! - and a **kept fill** drops the facts it cannot follow before it records its own decision
//!   ([`drop_unfollowable_facts`]) — the fill is a write, so it can correct the record it read where
//!   the audit can only report it. Without that, a record citing a neighbour would make the fill's
//!   own decision fail at the store, silently, while the response said `success: true`.
//!
//! # The framework is not this library's record
//!
//! `toolkit`, `ramen` and `actors` are shipped complete with the template
//! ([`crate::build::idf_projects::FRAMEWORK_COMPONENTS`]), so there is no provenance of this
//! library's to check and none to write. An audit names them as `shipped` rather than skipping them —
//! a spec for one is a leftover worth seeing — both writes refuse one asked for by name, and the
//! walks leave them out of their population so a clean library does not report three refusals nobody
//! has.
//!
//! # The rules
//!
//! Each is a disagreement between the record and something outside it, because a spec can only be
//! checked against a second opinion:
//!
//! - the **manifest** is authoritative on the kind (it decided the skeleton), and a component whose
//!   `CMakeLists.txt` states no kind is one no edit door can read back;
//! - a **device** belongs to a driver, and a driver names one with a part and a bus, because the part
//!   is the key into `device-facts` and the bus is what the seam stands in for;
//! - a **`device-facts` fact** must be *this* part's own document ([`document_is_the_parts_own`]) and
//!   one this build actually ships ([`rag_bundle::FACTS_DOCS`]); a document nothing can produce is
//!   not a reference;
//! - a driver **must record its own document**, because otherwise the audit has no bytes to stand on;
//! - and, once it has, **no other corpus rides beside it**: `device-facts` is keyed by part, so a
//!   second document is another device's page, and a protocol that came from two devices is a
//!   protocol that came from neither.
//!
//! # The record is written twice
//!
//! A component's contract is kept in two places: the graph, which every flow reads, and the rendered
//! `SPIRE.component.yaml` beside its code, which is the record a person opens. The file is a
//! projection, so it can never be the authority — but a projection that says something else is a
//! record written twice, and until [`record_disagreements`] nothing compared the two. `sd_card`
//! shipped that way: the graph held the add's early stub (a driver with no device, citing another
//! part's document) while the copy beside it held the contract the fill had written, and every read
//! answered from the graph — so the row described a component the tree did not.
//!
//! A disagreement is reported, never resolved by a read: the graph is what a decision ratified and the
//! copy is what an author may have edited last, so which of the two is meant is a question only a
//! person can answer (`idf_component_spec` is where they answer it). There is one direction in which
//! there is nothing to choose between: when the copy **states everything the graph states and more**,
//! the graph has simply not caught up, and [`repair_component`] adopts the tree's record through the
//! door the graph already carries.
//!
//! # Repair is deterministic, or it is a refusal
//!
//! [`repair_component`] tries **one** correction per call, in the order that loses least:
//!
//! 1. **the requirement** ([`catalogue_disagreements`]) — the three fields a build applies are the
//!    catalogue's to state, so a record that says otherwise is corrected to the row instead of being
//!    settled by a person. The one correction nothing has to be asked about, because there is nothing
//!    to choose;
//! 2. **the documents** ([`repaired_facts`]) — not a search: the part's own document is computable
//!    from the part (`ident_of(part) + ".md"`), so a repair either finds it in the corpus or refuses;
//! 3. **the tree's own record** — a copy that states everything the graph states and more is adopted,
//!    because a graph that has not caught up is not a second opinion;
//! 4. **the decision a kept fill never recorded** — a spec that still reads `stub` beside a kept gate
//!    is decided [`ComponentSource::Filled`], the same call `idf_component_edit` makes on success;
//! 5. **the rendered copy**, when the copy beside it states no contract the graph holds.
//!
//! Nothing here asks a model, and nothing here invents prose — a spec whose *description* is wrong is
//! a revision (`idf_component_spec`), which is the door that takes an author's words. Two records that
//! each state a contract and disagree are refused: a sweep that picked one would be the largest write
//! in the app behind the smallest verb.

use std::path::Path;

use serde::Serialize;
use spire_core::subsystems::graph::memory_graph::MemoryGraphMessage;
use tokio::sync::mpsc;

use super::component_persist;
use super::component_rows;
use super::component_spec::{
    self, ComponentDevice, ComponentSeam, ComponentSource, ComponentSpec, FactRef,
};
use super::component_status::components_of;
use crate::actors::rag_bundle;
use crate::build::edit_history;
use crate::build::idf_projects::{
    component_kind, document_is_the_parts_own, ident_of, is_framework_component, ComponentKind,
    DEVICE_FACTS_DOMAIN,
};

/// Is `document` one this build's `device-facts` corpus ships?
///
/// The corpus is compiled in, so the answer is a property of the binary rather than of the tree: a
/// spec recording a document this build does not carry is a reference a later fill cannot follow,
/// whichever machine it runs on.
fn ships(document: &str) -> bool {
    rag_bundle::FACTS_DOCS
        .iter()
        .any(|(name, _)| *name == document)
}

/// The part's own `device-facts` page, when the record already names one.
///
/// The corpus is keyed by part — one document per part, named for it — so the presence of the part's
/// own page is what turns every *other* corpus into "another device's page" rather than context.
fn own_document<'a>(part: &str, facts: &'a [FactRef]) -> Option<&'a str> {
    facts.iter().find_map(|fact| {
        let source = fact.source.trim();
        (fact.corpus.trim() == DEVICE_FACTS_DOMAIN
            && !part.is_empty()
            && document_is_the_parts_own(part, source)
            && ships(source))
        .then_some(source)
    })
}

/// Why one fact cannot be followed — the check's words, and only ever about the fact itself.
///
/// Split out because two legs ask it: [`provenance_problems`] reports the sentence, and
/// [`drop_unfollowable_facts`] removes the fact it names. One function, so the sentence a person reads
/// in an audit is the reason a fill dropped the fact rather than two wordings that agree until they
/// do not.
///
/// `part` is the device's part and is empty when the spec names no device; `own` is the part's own
/// page when the record names one ([`own_document`]); `index` only locates a fact that names nothing.
fn fact_sentence(part: &str, own: Option<&str>, fact: &FactRef, index: usize) -> Option<String> {
    let corpus = fact.corpus.trim();
    let source = fact.source.trim();
    if corpus.is_empty() || source.is_empty() {
        return Some(format!("fact {} names no corpus or no document", index + 1));
    }
    if corpus != DEVICE_FACTS_DOMAIN {
        return own.map(|own| {
            format!(
                "records '{source}' from '{corpus}' beside '{own}' — device-facts is keyed by part, \
                 and the part's own document is this component's protocol; a corpus beside it is \
                 another device's page"
            )
        });
    }
    if part.is_empty() {
        return Some(format!(
            "stands on '{source}' from device-facts with no device to look it up by"
        ));
    }
    if !document_is_the_parts_own(part, source) {
        return Some(format!(
            "records '{source}' as a fact about '{part}', but that is another part's document"
        ));
    }
    if !ships(source) {
        return Some(format!(
            "records '{source}', which is not in FACTS_DOCS — the corpus ships no such document"
        ));
    }
    None
}

/// Every way `spec` disagrees with the tree at `root`, the corpus this build ships and the catalogue
/// row for its component, as sentences a person can act on. Empty means the record can be followed.
///
/// The catalogue is the third opinion and the only one the record does not own: `component_rows` states
/// what a component requires of the build, so a spec that states the three requirement fields
/// differently describes a build nobody gets ([`catalogue_disagreements`]).
///
/// Pure: no store, no write, no network. That is what lets the CI test and the in-app tool run the
/// same rules — the alternative is two checkers that agree until they do not.
pub fn provenance_problems(root: &Path, spec: &ComponentSpec) -> Vec<String> {
    let mut problems = Vec::new();
    let ident = ident_of(&spec.name);
    let driver = spec.kind == ComponentKind::Driver;

    // The manifest is authoritative — it decided the skeleton — and a component whose manifest states
    // nothing is one no door can read back (`implied_component_spec` refuses it by name).
    let dir = root.join("components").join(&ident);
    if !dir.is_dir() {
        problems.push(format!(
            "has a spec, but {} is not in the tree — the spec describes a component the library does \
             not hold",
            dir.display()
        ));
    } else {
        match component_kind(root, &ident) {
            Some(stated) if stated == spec.kind => {}
            Some(stated) => problems.push(format!(
                "says it is a {}, but components/{ident}/CMakeLists.txt states `{}`",
                spec.kind.as_str(),
                stated.as_str()
            )),
            None => problems.push(format!(
                "components/{ident}/CMakeLists.txt states no kind, so no edit door can read this \
                 component"
            )),
        }
    }

    // A device belongs to a driver, and the part is the authoritative `device-facts` key.
    match (&spec.device, spec.kind) {
        (None, ComponentKind::Driver) => {
            problems.push("is a driver but names no device".to_string())
        }
        (Some(_), kind) if kind != ComponentKind::Driver => {
            problems.push(format!("names a device, but a {} has none", kind.as_str()))
        }
        _ => {}
    }
    let part = spec
        .device
        .as_ref()
        .map(|device| device.part.trim())
        .unwrap_or_default();
    if let Some(device) = &spec.device {
        if part.is_empty() {
            problems.push(
                if driver {
                    "is a driver but names no part"
                } else {
                    "names a device but states no part"
                }
                .to_string(),
            );
        }
        if device.bus.trim().is_empty() {
            problems.push(
                if driver {
                    "is a driver but names no bus"
                } else {
                    "names a device but states no bus"
                }
                .to_string(),
            );
        }
    }

    // Each fact is a document something can go and get again, and `fact_sentence` is the whole rule:
    // for `device-facts` the corpus is keyed by part, so a fact there is either *this* part's
    // document or it is another device's protocol recorded as this one's — and once the part's own
    // page is recorded, a corpus beside it is another device's page too.
    let own_document = own_document(part, &spec.facts);
    for (index, fact) in spec.facts.iter().enumerate() {
        if let Some(sentence) = fact_sentence(part, own_document, fact, index) {
            problems.push(sentence);
        }
    }
    if driver && !part.is_empty() && own_document.is_none() {
        problems.push(format!(
            "is a driver for '{part}' but records no device-facts document of its own"
        ));
    }

    // The catalogue, last and in its own words: what the component *requires of the build*, which is
    // the one part of a record the record does not own — `component_rows` states it, the scaffold
    // applies it, and a spec that says something else describes a build nobody gets.
    problems.extend(catalogue_disagreements(spec));

    problems
}

/// Every way `spec`'s **requirements** disagree with the catalogue row for its component.
///
/// The three fields a build applies — `kconfig`, `seam` and `host_test_requires` — are the catalogue's
/// to state: the scaffold reads the row (`component_rows::requirements_for`) when it writes the
/// `sdkconfig`, the include path and both ends of the seam, so a record that states them differently
/// is not a second author with a different view, it is a claim about a build nobody gets.
///
/// That is what makes this the one disagreement a **repair** settles without a person
/// ([`RepairKind::Requirements`], the correction [`repair_component`] tries before any of its numbered
/// ones) while two authored records stay refused: there is nothing to choose here, because the row has
/// already decided what the build does.
///
/// A component the table does not describe disagrees with nothing: no row means no second opinion, and
/// that component's requirements are the project's own — which is also why a library's own components
/// never reach this check.
///
/// Pure, like the rest: one table lookup, no read of the tree, no store. The sentences are the structure
/// [`field_disagreements`] uses, so a person comparing them reads one vocabulary.
pub fn catalogue_disagreements(spec: &ComponentSpec) -> Vec<String> {
    let Some(row) = component_rows::row_for(&spec.name) else {
        return Vec::new();
    };
    let catalogue = component_rows::spec_from_row(row);
    let mut sentences = Vec::new();
    if spec.kconfig != catalogue.kconfig {
        sentences.push(format!(
            "requires the sdkconfig lines {}, but the catalogue's row for it requires {}",
            listed(&spec.kconfig),
            listed(&catalogue.kconfig)
        ));
    }
    if spec.seam != catalogue.seam {
        sentences.push(format!(
            "is handed {}, but the catalogue's row hands it {}",
            seam_summary(spec.seam.as_ref()),
            seam_summary(catalogue.seam.as_ref())
        ));
    }
    if spec.host_test_requires != catalogue.host_test_requires {
        sentences.push(format!(
            "puts {} on its own host test's include path, but the catalogue's row puts {}",
            listed(&spec.host_test_requires),
            listed(&catalogue.host_test_requires)
        ));
    }
    sentences
}

/// **The facts a repair should state**: exactly the part's own `device-facts` document, when this
/// build ships one.
///
/// Computed rather than searched for. `Err` is the refusal a repair reports verbatim: a spec with no
/// device has no part to key the corpus by, and a part the corpus does not document has no document of
/// its own — writing one would be inventing the very record the repair exists to correct.
pub fn repaired_facts(spec: &ComponentSpec) -> Result<Vec<FactRef>, String> {
    let Some(device) = &spec.device else {
        return Err(
            "it names no device, so there is no part to look a device-facts document up by"
                .to_string(),
        );
    };
    let part = device.part.trim();
    if part.is_empty() {
        return Err(
            "its device names no part, so there is nothing to key the corpus by".to_string(),
        );
    }
    let own = format!("{}.md", ident_of(part));
    if !ships(&own) {
        return Err(format!(
            "device-facts ships no '{own}', so there is no document of this part's own to record — \
             write the corpus page first, then repair the spec"
        ));
    }
    Ok(vec![FactRef {
        corpus: DEVICE_FACTS_DOMAIN.to_string(),
        source: own,
    }])
}

/// **The facts a kept fill may carry forward** — `spec.facts` minus every fact the check refuses
/// *by fact*, returned as the sentences that were dropped.
///
/// A fill merges the documents it was written from into the record it read, and that record can be
/// the one thing in the app that is wrong: `sen66` cited a neighbour's page. `ComponentSpec::validate`
/// refuses such a fact at the store, so a merge that kept it would make the decision fail *silently* —
/// the edit reports `success: true`, the old record stays, and the next fill reads the same lie. A
/// fill is a write, so it can do what an audit may not: drop what it cannot follow, and name it in
/// the answer.
///
/// Only facts move. The prose, the invariants, the roles and the device are the author's, and a fill
/// that dropped them would be deciding a contract nobody asked for. Nor is anything invented: a driver
/// left with no document of its own is still unfollowable, and that absence is the audit's finding and
/// [`repaired_facts`]' to correct.
pub fn drop_unfollowable_facts(spec: &mut ComponentSpec) -> Vec<String> {
    let part = spec
        .device
        .as_ref()
        .map(|device| device.part.trim().to_string())
        .unwrap_or_default();
    // Read before anything moves: the part's own page is what makes a corpus beside it another
    // device's page, whether the page came from the record or from this fill's retrieval.
    let own = own_document(&part, &spec.facts).map(str::to_string);
    let mut dropped = Vec::new();
    let mut kept = Vec::with_capacity(spec.facts.len());
    for (index, fact) in std::mem::take(&mut spec.facts).into_iter().enumerate() {
        match fact_sentence(&part, own.as_deref(), &fact, index) {
            Some(sentence) => dropped.push(sentence),
            None => kept.push(fact),
        }
    }
    spec.facts = kept;
    dropped
}

/// The documents a spec records, as `corpus/document`, in one line — the structure a sentence compares.
fn documents(facts: &[FactRef]) -> String {
    if facts.is_empty() {
        return "nothing".to_string();
    }
    facts
        .iter()
        .map(|fact| format!("{}/{}", fact.corpus.trim(), fact.source.trim()))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The device a spec records, in one line — `'part' on bus`, or `no device`.
fn device_summary(device: Option<&ComponentDevice>) -> String {
    let Some(device) = device else {
        return "no device".to_string();
    };
    let part = device.part.trim();
    let bus = device.bus.trim();
    match device.address.as_deref().map(str::trim) {
        Some(address) if !address.is_empty() => format!("'{part}' on {bus} at {address}"),
        _ => format!("'{part}' on {bus}"),
    }
}

/// `'text'`, shortened so one long description does not fill a tooltip; `nothing` when empty.
fn quoted(text: &str) -> String {
    let text = text.trim().replace('\n', " ");
    if text.is_empty() {
        return "nothing".to_string();
    }
    let short: String = text.chars().take(60).collect();
    if text.chars().count() > 60 {
        format!("'{short}…'")
    } else {
        format!("'{short}'")
    }
}

/// `[a, b]`, or `nothing` — the structure the role and invariant sentences compare.
fn listed(items: &[String]) -> String {
    if items.is_empty() {
        return "nothing".to_string();
    }
    format!("[{}]", items.join(", "))
}

/// **Does `superset` state everything `subset` states?** — the one question that makes adopting one
/// record over another a correction rather than a choice.
///
/// Field by field, `superset` has to say the same thing wherever `subset` speaks; where `subset` is
/// silent the superset is free. Two records with no such direction — each stating something the other
/// contradicts — are a disagreement no repair may settle ([`record_disagreements`]).
///
/// The documents are deliberately out of the comparison: `device-facts` is keyed by part, so a fact is
/// either the part's own page or another device's, and which it is is computable ([`repaired_facts`])
/// rather than a matter of which record was read last.
fn states_everything(superset: &ComponentSpec, subset: &ComponentSpec) -> bool {
    superset.kind == subset.kind
        && (subset.description.trim().is_empty()
            || superset.description.trim() == subset.description.trim())
        && subset
            .invariants
            .iter()
            .all(|invariant| superset.invariants.contains(invariant))
        && (subset.device.is_none() || superset.device == subset.device)
        && subset
            .provides
            .iter()
            .all(|role| superset.provides.contains(role))
        && subset
            .kconfig
            .iter()
            .all(|line| superset.kconfig.contains(line))
        && (subset.seam.is_none() || superset.seam == subset.seam)
        && subset
            .host_test_requires
            .iter()
            .all(|root| superset.host_test_requires.contains(root))
}

/// The fields two records disagree about, each in a sentence a person can act on — everything except
/// the documents, which [`facts_disagreement`] words on its own because they are keyed by part.
fn field_disagreements(graph: &ComponentSpec, copy: &ComponentSpec) -> Vec<String> {
    let file = component_persist::COMPONENT_SPEC_FILE;
    let mut sentences = Vec::new();
    if graph.kind != copy.kind {
        sentences.push(format!(
            "says it is a {}, but the copy beside it says it is a {} ({file})",
            graph.kind.as_str(),
            copy.kind.as_str()
        ));
    }
    if graph.description.trim() != copy.description.trim() {
        sentences.push(format!(
            "records {} as its description, but the copy beside it records {}",
            quoted(&graph.description),
            quoted(&copy.description)
        ));
    }
    if graph.invariants != copy.invariants {
        sentences.push(format!(
            "records the invariants {}, but the copy beside it records {}",
            listed(&graph.invariants),
            listed(&copy.invariants)
        ));
    }
    if graph.device != copy.device {
        sentences.push(format!(
            "records {}, but the copy beside it records {}",
            device_summary(graph.device.as_ref()),
            device_summary(copy.device.as_ref())
        ));
    }
    if graph.provides != copy.provides {
        sentences.push(format!(
            "provides the roles {}, but the copy beside it provides {}",
            listed(&graph.provides),
            listed(&copy.provides)
        ));
    }
    if graph.kconfig != copy.kconfig {
        sentences.push(format!(
            "requires the sdkconfig lines {}, but the copy beside it requires {}",
            listed(&graph.kconfig),
            listed(&copy.kconfig)
        ));
    }
    if graph.seam != copy.seam {
        sentences.push(format!(
            "is handed {}, but the copy beside it is handed {}",
            seam_summary(graph.seam.as_ref()),
            seam_summary(copy.seam.as_ref())
        ));
    }
    if graph.host_test_requires != copy.host_test_requires {
        sentences.push(format!(
            "puts {} on its own host test's include path, but the copy beside it puts {}",
            listed(&graph.host_test_requires),
            listed(&copy.host_test_requires)
        ));
    }
    sentences
}

/// `the host seam include …, type …`, or `no host seam` — how a seam reads in a sentence.
///
/// The whole seam rather than a summary of it: the comparison is on all seven names, so a sentence
/// that named only some of them could report a difference it does not show.
fn seam_summary(seam: Option<&ComponentSeam>) -> String {
    match seam {
        None => "no host seam".to_string(),
        Some(seam) => format!("the host seam {seam}"),
    }
}

/// The documents two records disagree about, in one sentence — or nothing, when they agree.
fn facts_disagreement(graph: &ComponentSpec, copy: &ComponentSpec) -> Option<String> {
    (graph.facts != copy.facts).then(|| {
        format!(
            "stands on the documents {}, but the copy beside it stands on {}",
            documents(&graph.facts),
            documents(&copy.facts)
        )
    })
}

/// Every way two records of one component disagree, the documents included.
fn spec_disagreements(graph: &ComponentSpec, copy: &ComponentSpec) -> Vec<String> {
    let mut sentences = field_disagreements(graph, copy);
    sentences.extend(facts_disagreement(graph, copy));
    sentences
}

/// What the rendered `SPIRE.component.yaml` beside a component says, as one reader answers.
///
/// Three states rather than an `Option`, because a repair has to tell them apart: nothing is there, or
/// something is there but it is not this component's spec (with the sentence saying why), or it is this
/// component's record.
enum CopyState {
    /// No copy is beside the component. The graph is authority, and a projection nobody has rendered
    /// disagrees with nothing — every door that stores a spec writes one, so its absence is a record
    /// not yet projected rather than a second opinion.
    Absent,
    /// A copy is there, and it cannot be read as this component's record.
    Broken(String),
    /// The copy, with the tree's spelling of the name (the directory is the identity).
    Spec(Box<ComponentSpec>),
}

/// Read the copy beside `ident` ([`CopyState`]) — never an `Err`, because a copy that cannot be read is
/// an answer about the record rather than a failure of the read.
fn read_copy(root: &Path, ident: &str) -> CopyState {
    let file = component_persist::COMPONENT_SPEC_FILE;
    let dir = root.join("components").join(ident);
    // A component the tree does not hold is `provenance_problems`' finding; there is no copy beside it
    // to ask about, and two sentences for one absence would be one too many.
    if !dir.is_dir() {
        return CopyState::Absent;
    }
    let text = match std::fs::read_to_string(dir.join(file)) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return CopyState::Absent,
        Err(e) => {
            return CopyState::Broken(format!("components/{ident}/{file} could not be read: {e}"))
        }
    };
    let mut spec = match component_spec::parse_yaml(&text) {
        Ok(spec) => spec,
        Err(e) => {
            return CopyState::Broken(format!(
                "components/{ident}/{file} is not a component spec: {e}"
            ))
        }
    };
    if ident_of(&spec.name) != ident {
        return CopyState::Broken(format!(
            "components/{ident}/{file} names '{}', but ships in components/{ident}",
            spec.name.trim()
        ));
    }
    spec.name = ident.to_string();
    CopyState::Spec(Box::new(spec))
}

/// **Every way `name`'s stored spec disagrees with the copy rendered beside it** — the check the two
/// records never had.
///
/// The graph is authority and the copy is its projection, so this is not a vote between equals: a
/// disagreement means one of the two writes did not happen, and which one is a question for the person
/// who last edited the component. What it must not be is invisible — a row that shows a contract whose
/// file says something else describes a component nobody can trust, and `sd_card` stayed that way
/// because no read ever put the two side by side.
///
/// A component with **no copy** disagrees with nothing: the projection is written by every door that
/// stores a spec, so its absence is not a second opinion. A copy that cannot be read as this
/// component's spec is the finding, because a record nobody can parse is a record nobody can follow.
///
/// Pure: one file, no store, no write — the structure [`provenance_problems`] has, and for the same reason.
pub fn record_disagreements(root: &Path, name: &str, stored: &ComponentSpec) -> Vec<String> {
    match read_copy(root, &ident_of(name)) {
        CopyState::Absent => Vec::new(),
        CopyState::Broken(sentence) => vec![sentence],
        CopyState::Spec(copy) => spec_disagreements(stored, copy.as_ref()),
    }
}

/// **Every way `name`'s stored spec cannot be trusted** — the provenance rules and the disagreement
/// with the rendered copy, in one list.
///
/// This is the one answer a row's mark, an audit's finding and a repair's report all read, so the three
/// cannot describe one record three ways. Empty means the record can be followed *and* says the same
/// thing in both places it is written.
pub fn problems(root: &Path, name: &str, stored: &ComponentSpec) -> Vec<String> {
    let mut problems = provenance_problems(root, stored);
    problems.extend(record_disagreements(root, name, stored));
    problems
}

/// Where the spec an audit read came from.
///
/// The **graph** is authority; the file is the projection beside it, believed only when the graph has
/// nothing (the same order [`component_persist::load_component_spec`] establishes). `Implied` is a
/// component nobody has described: there is no record to follow, which is not the same as a record
/// that cannot be followed. `Shipped` is the framework's ([`is_framework_component`]): its spec is the
/// template's, so there is no record here to follow at all — and a spec that exists anyway is the
/// finding, not a record to audit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SpecOrigin {
    Graph,
    File,
    Implied,
    Shipped,
}

impl SpecOrigin {
    pub fn as_str(self) -> &'static str {
        match self {
            SpecOrigin::Graph => "graph",
            SpecOrigin::File => "file",
            SpecOrigin::Implied => "implied",
            SpecOrigin::Shipped => "shipped",
        }
    }
}

/// One component as an audit read it: what was read, and every way it cannot be trusted.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AuditedComponent {
    pub component: String,
    pub origin: SpecOrigin,
    /// What [`problems`] answers for the record this read found.
    pub problems: Vec<String>,
}

/// What a repair did about one component.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RepairVerdict {
    /// Nothing was wrong, so nothing was written.
    Clean,
    /// The record was corrected — which correction is [`RepairKind`]'s answer.
    Repaired,
    /// It cannot be repaired from what the tree and the corpus hold, and nothing was written.
    Refused,
}

/// **Which correction a repair made** — one per call, in the order [`repair_component`] tries them.
///
/// Named in the answer rather than left to be inferred from the structure of the write: a person reading
/// "repaired" wants to know whether a requirement was taken from the catalogue, a document recomputed,
/// a record adopted from the tree, a decision recorded, or a copy re-rendered — they are five different
/// statements about what the graph now holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RepairKind {
    /// The three requirement fields were taken from the catalogue row, because the row is what the
    /// scaffold applies and a record that states them differently describes a build nobody gets. The
    /// one correction that is a matter of **fact** rather than of authorship, and so the only one a
    /// repair makes without a person ([`catalogue_disagreements`]).
    Requirements,
    /// The documents were recomputed as the part's own `device-facts` page, and nothing beside it.
    Facts,
    /// The graph's spec was re-stated from the copy the tree already holds, because the copy stated
    /// everything the graph did and more.
    Adopt,
    /// A kept fill's decision was recorded: the spec now reads [`ComponentSource::Filled`].
    Decide,
    /// The rendered copy was written from the graph, which is authority over its own projection.
    Render,
}

/// One component as a repair answered for it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RepairOutcome {
    pub component: String,
    pub outcome: RepairVerdict,
    /// Which correction ran — `None` for [`RepairVerdict::Clean`] (nothing was written) and for
    /// [`RepairVerdict::Refused`] (nothing was written either).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repair: Option<RepairKind>,
    /// What was wrong with it, in the words [`problems`] uses.
    pub problems: Vec<String>,
    /// The documents it now records — empty unless the outcome is [`RepairVerdict::Repaired`].
    pub facts: Vec<FactRef>,
    /// The door the record came through, preserved: a repair corrects a record, it does not decide a
    /// new one — unless the decision it is missing is a kept fill's, which is [`RepairKind::Decide`].
    /// `None` when nothing was read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// Why it was refused, when it was.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// **What `name`'s spec says, and every way it cannot be trusted.**
///
/// Reads the graph first and the rendered copy second, never the other way round: the copy is a
/// projection, so it is believed only when the graph has nothing — but a stored spec is then compared
/// with that copy, because two records that disagree are one record written twice
/// ([`record_disagreements`]). A component with neither is [`SpecOrigin::Implied`] with no problems —
/// nobody has described it, which is the add's business rather than an audit's finding.
///
/// A shipped component is [`SpecOrigin::Shipped`]: its spec is the template's, so there is nothing of
/// this library's to check. The audit still names it — a clean library's report lists the three rather
/// than quietly leaving them out — and a spec that exists anyway is reported, because that is a write
/// that should not have happened and a leftover nobody would otherwise see.
pub async fn audit_component(
    mg_tx: &mpsc::Sender<MemoryGraphMessage>,
    root: &Path,
    library: &str,
    name: &str,
) -> Result<AuditedComponent, String> {
    let ident = ident_of(name);
    if is_framework_component(&ident) {
        let stored = component_persist::load_component_spec(mg_tx, library, &ident)
            .await?
            .is_some();
        let copy = root
            .join("components")
            .join(&ident)
            .join(component_persist::COMPONENT_SPEC_FILE)
            .is_file();
        return Ok(AuditedComponent {
            problems: (stored || copy)
                .then(|| crate::build::idf_projects::framework_record_refusal(&ident))
                .into_iter()
                .collect(),
            component: ident,
            origin: SpecOrigin::Shipped,
        });
    }
    if let Some(spec) = component_persist::load_component_spec(mg_tx, library, &ident).await? {
        return Ok(AuditedComponent {
            problems: problems(root, &ident, &spec),
            component: ident,
            origin: SpecOrigin::Graph,
        });
    }
    let file = root
        .join("components")
        .join(&ident)
        .join(component_persist::COMPONENT_SPEC_FILE);
    if file.is_file() {
        let problems = match std::fs::read_to_string(&file)
            .map_err(|e| format!("{}: {e}", file.display()))
            .and_then(|text| component_spec::parse_yaml(&text))
        {
            Ok(mut spec) => {
                if ident_of(&spec.name) != ident {
                    vec![format!(
                        "names '{}', but ships in components/{ident}",
                        spec.name.trim()
                    )]
                } else {
                    spec.name = ident.clone();
                    provenance_problems(root, &spec)
                }
            }
            Err(e) => vec![format!("is not a component spec: {e}")],
        };
        return Ok(AuditedComponent {
            component: ident,
            origin: SpecOrigin::File,
            problems,
        });
    }
    Ok(AuditedComponent {
        component: ident,
        origin: SpecOrigin::Implied,
        problems: Vec::new(),
    })
}

/// Every component of `root` — or the one `only` names — audited against the tree and the corpus.
///
/// Sorted, because [`components_of`] is: two audits of one library answer in the same order, so a
/// report can be read as a diff. A shipped component is in the report as [`SpecOrigin::Shipped`] —
/// named rather than skipped, because it is part of what the audit looked at.
pub async fn audit_components(
    mg_tx: &mpsc::Sender<MemoryGraphMessage>,
    root: &Path,
    only: Option<&str>,
) -> Result<Vec<AuditedComponent>, String> {
    let names = match only {
        Some(name) => vec![ident_of(name)],
        None => components_of(root),
    };
    let library = edit_history::library_name(&root.to_string_lossy());
    let mut audited = Vec::new();
    for name in names {
        audited.push(audit_component(mg_tx, root, &library, &name).await?);
    }
    Ok(audited)
}

/// **Correct `name`'s record, or say why it cannot be corrected** — the one repair.
///
/// The rules, in the order they matter:
///
/// 1. **The framework is not this library's record.** `toolkit`, `ramen` and `actors` are shipped
///    complete with the template, so there is nothing here to correct and nothing to read: refused by
///    name ([`crate::build::idf_projects::framework_record_refusal`]), before the store is touched.
/// 2. **A repair corrects a record; it does not mint one.** A component with no stored spec and no
///    rendered copy is [`RepairVerdict::Refused`] — filling a library's blanks is `idf_add_component`
///    and `idf_component_backfill`'s business, and a "fix the drift" walk that decided contracts
///    nobody asked for would be the largest write in the app behind the smallest verb. A copy that is
///    there but is not this component's spec is a refusal too: writing over it would discard the one
///    record somebody did write.
/// 3. **One correction per call, in the order that loses least** ([`RepairKind`]): the requirement,
///    taken from the catalogue because the row is what the build applies; the documents
///    ([`repaired_facts`], recomputed and never guessed); the tree's own record, adopted only when it
///    states everything the graph states and more, so that nothing graph-side is lost; the decision a
///    kept fill never recorded; and finally the rendered copy, when the copy beside it states no
///    contract the graph holds. The requirement is tried first because [`corrected_problems`] checks it
///    too: a correction that left it stale would be refused for a reason the first branch settles.
/// 4. **Two records that each state a contract, and disagree, are refused rather than settled.** The
///    graph is authority and the copy is its projection, but neither is authority over the other's
///    *words*, so the answer is the author's door (`idf_component_spec`), named in the refusal. The
///    **requirement** is not such a disagreement: the catalogue states it and the scaffold applies it,
///    so one side is not an author's opinion but the build's own behaviour.
/// 5. **The record has to hold after the write, not merely be less wrong.** Every correction is
///    re-checked against the same rules and a remaining problem is the refusal, because an outcome of
///    `repaired` has to mean the record can be followed now.
/// 6. **The door is preserved.** A repair is not a new decision: a `filled` component stays `filled`,
///    and a `stub` stays a `stub`, and the version only moves because the spec moved — the rule every
///    other write follows ([`component_persist::decide_component_spec`]). The one exception is the
///    decision a kept fill never landed: that is recorded as what it is
///    ([`RepairKind::Decide`]), because leaving it out is the orange row this door exists to clear.
///
/// `Err` is a store failure, not a verdict — every *answer* about a component is an outcome.
pub async fn repair_component(
    mg_tx: &mpsc::Sender<MemoryGraphMessage>,
    root: &Path,
    library: &str,
    name: &str,
) -> Result<RepairOutcome, String> {
    let ident = ident_of(name);
    // The answer's component is cloned into the closure so `ident` itself stays free for the outcomes
    // that move it.
    let component = ident.clone();
    let outcome = move |outcome: RepairVerdict,
                        repair: Option<RepairKind>,
                        problems: Vec<String>,
                        reason: Option<String>| RepairOutcome {
        component: component.clone(),
        outcome,
        repair,
        problems,
        facts: Vec::new(),
        source: None,
        reason,
    };

    // Before the store, before the copy: a repair must never be the first write to a shipped
    // component, and the answer is the refusal rather than silence — a caller that named it deserves
    // to be told. `problems` stays empty because nothing is wrong with the framework: it is simply
    // not this library's record.
    if is_framework_component(&ident) {
        return Ok(outcome(
            RepairVerdict::Refused,
            None,
            Vec::new(),
            Some(crate::build::idf_projects::framework_record_refusal(&ident)),
        ));
    }

    let stored = component_persist::load_component_spec(mg_tx, library, &ident).await?;
    let copy = read_copy(root, &ident);
    let spec =
        match (&stored, &copy) {
            (Some(spec), _) => spec.clone(),
            // A copy is read rather than backfilled: a backfill would store the spec before this function
            // knows whether it can be repaired, which is a write an outcome of `refused` must not have
            // made.
            (None, CopyState::Spec(copy)) => copy.as_ref().clone(),
            (None, CopyState::Broken(sentence)) => return Ok(outcome(
                RepairVerdict::Refused,
                None,
                vec![sentence.clone()],
                Some(
                    "the copy beside the component is not this one's spec, so there is nothing to \
                     correct — write the spec first"
                        .to_string(),
                ),
            )),
            (None, CopyState::Absent) => {
                return Ok(outcome(
                    RepairVerdict::Refused,
                    None,
                    Vec::new(),
                    Some(format!(
                    "components/{ident} has no stored spec and no {} — there is no provenance to \
                     repair",
                    component_persist::COMPONENT_SPEC_FILE
                )),
                ))
            }
        };

    let source = component_persist::load_component_record(mg_tx, library, &ident)
        .await?
        .map(|record| record.decision.source)
        .unwrap_or(ComponentSource::Stated);

    // Every way the two records cannot be trusted, in the words the row and the audit use: the
    // provenance rules, then the disagreement between the graph's spec and the copy beside it.
    let problems = {
        let mut problems = provenance_problems(root, &spec);
        if stored.is_some() {
            problems.extend(match &copy {
                CopyState::Absent => Vec::new(),
                CopyState::Broken(sentence) => vec![sentence.clone()],
                CopyState::Spec(copy) => spec_disagreements(&spec, copy.as_ref()),
            });
        }
        problems
    };

    // Not a problem the check reports, and the third thing a repair corrects: a kept fill whose
    // decision never landed reads as a stub beside a green gate — `record_undecided` on the row.
    let undecided = stored.is_some()
        && spec.has_contract()
        && source != ComponentSource::Filled
        && last_edit_kept(mg_tx, root, &ident).await;

    if problems.is_empty() && !undecided {
        let mut clean = outcome(RepairVerdict::Clean, None, Vec::new(), None);
        clean.source = Some(source.as_str().to_string());
        return Ok(clean);
    }

    // A kept fill is what the record should say, so a correction made now is decided through that door
    // rather than the stale one — otherwise fixing the documents would leave the row orange.
    let door = if undecided {
        ComponentSource::Filled
    } else {
        source
    };

    // Which way the two records relate, when a copy is there: [`states_everything`] says one states
    // everything the other does, so a write over either loses nothing. Neither direction is a conflict.
    let (copy_states_nothing_new, copy_states_everything) = match &copy {
        CopyState::Spec(copy) => (
            states_everything(&spec, copy.as_ref()),
            states_everything(copy.as_ref(), &spec),
        ),
        // A copy that is not a spec is a record somebody wrote: nothing here renders over it unseen.
        CopyState::Broken(_) => (false, false),
        CopyState::Absent => (true, false),
    };

    let mut reasons: Vec<String> = Vec::new();

    // The record as it *should* read, before any correction is chosen: the catalogue's three fields are
    // not a matter of authorship, so every branch below writes this spec rather than the stored one and
    // none of them can put back a requirement the build does not apply. Branch 0 is the one that also
    // *reports* the difference; for the others it is the invariant of their write.
    let mut intended = spec.clone();
    component_rows::state_requirements_on(&mut intended);

    // 0. The requirement, taken from the catalogue — the one correction that is a matter of fact rather
    //    than of authorship, and so the only one made without a person being asked. Unlike two authored
    //    records (rule 4, refused below) there is nothing to choose between: the row states what the
    //    scaffold applies, so a record that says otherwise describes a build nobody gets.
    //
    //    Tried first so no later correction is refused for a reason this branch can settle:
    //    `corrected_problems` runs the same check, and a document corrected onto a stale requirement
    //    would fail it.
    //
    //    Held to the same guard every write that renders the copy is held to: a copy stating something
    //    the graph does not hold is not something this correction may render over, so the requirement
    //    waits for the adopt below, which takes the copy's words *and* re-states the requirement on them.
    if !catalogue_disagreements(&spec).is_empty() && copy_states_nothing_new {
        let mut repaired = intended.clone();
        repaired.facts = spec.facts.clone();
        if let Err(reason) = corrected_problems(root, &repaired) {
            reasons.push(reason);
        } else {
            component_persist::store_component_spec(mg_tx, library, &repaired).await?;
            component_persist::decide_component_spec(mg_tx, library, &repaired, door).await?;
            component_persist::write_component_spec_file(root, &ident, &repaired)?;
            return Ok(RepairOutcome {
                component: ident,
                outcome: RepairVerdict::Repaired,
                repair: Some(RepairKind::Requirements),
                problems,
                facts: repaired.facts,
                source: Some(door.as_str().to_string()),
                reason: None,
            });
        }
    }

    // 1. The documents, recomputed as the part's own page — provided the write that renders the copy
    //    beside it afterwards would not lose anything the copy states.
    match repaired_facts(&intended) {
        Ok(facts) if facts != intended.facts && copy_states_nothing_new => {
            let mut repaired = intended.clone();
            repaired.facts = facts;
            if let Err(reason) = corrected_problems(root, &repaired) {
                reasons.push(reason);
            } else {
                component_persist::store_component_spec(mg_tx, library, &repaired).await?;
                component_persist::decide_component_spec(mg_tx, library, &repaired, door).await?;
                component_persist::write_component_spec_file(root, &ident, &repaired)?;
                return Ok(RepairOutcome {
                    component: ident,
                    outcome: RepairVerdict::Repaired,
                    repair: Some(RepairKind::Facts),
                    problems,
                    facts: repaired.facts,
                    source: Some(door.as_str().to_string()),
                    reason: None,
                });
            }
        }
        // The documents already are the part's own: nothing for this correction to say.
        Ok(_) => {}
        Err(reason) => reasons.push(reason),
    }

    // 2. The record the tree already states, adopted when it says everything the graph says and more:
    //    then there is no choice between two records — the graph simply has not caught up.
    if copy_states_everything && !copy_states_nothing_new {
        if let CopyState::Spec(copy) = &copy {
            let mut adopted = copy.as_ref().clone();
            adopted.name = ident.clone();
            // The copy is the author's record of everything but the requirement: the catalogue states
            // what the build applies, and adopting a copy's stale lines would put back a build nobody
            // gets — `corrected_problems` would refuse the write for exactly that.
            component_rows::state_requirements_on(&mut adopted);
            // Adopting a record that cites another device's page would keep the very lie this door
            // exists to correct, so the documents are recomputed wherever they can be.
            if let Ok(facts) = repaired_facts(&adopted) {
                adopted.facts = facts;
            }
            if let Err(reason) = corrected_problems(root, &adopted) {
                reasons.push(reason);
            } else {
                component_persist::store_component_spec(mg_tx, library, &adopted).await?;
                component_persist::decide_component_spec(mg_tx, library, &adopted, door).await?;
                component_persist::write_component_spec_file(root, &ident, &adopted)?;
                return Ok(RepairOutcome {
                    component: ident,
                    outcome: RepairVerdict::Repaired,
                    repair: Some(RepairKind::Adopt),
                    problems,
                    facts: adopted.facts,
                    source: Some(door.as_str().to_string()),
                    reason: None,
                });
            }
        }
    }

    // 3. The decision a kept fill never landed — recorded as what it is, not as the door the stale
    //    record carries.
    if undecided && problems.is_empty() {
        let decided = component_persist::decide_component_spec(
            mg_tx,
            library,
            &spec,
            ComponentSource::Filled,
        )
        .await?;
        return Ok(RepairOutcome {
            component: ident,
            outcome: RepairVerdict::Repaired,
            repair: Some(RepairKind::Decide),
            problems,
            facts: spec.facts.clone(),
            source: Some(decided.decision.source.as_str().to_string()),
            reason: None,
        });
    }

    // 4. The rendered copy, when the graph's own record is sound and the copy is the only thing
    //    disagreeing with it: rendering loses nothing the copy states, and the graph is authority over
    //    its own projection.
    if stored.is_some()
        && copy_states_nothing_new
        && matches!(&copy, CopyState::Spec(_))
        && provenance_problems(root, &intended).is_empty()
    {
        component_persist::write_component_spec_file(root, &ident, &intended)?;
        return Ok(RepairOutcome {
            component: ident,
            outcome: RepairVerdict::Repaired,
            repair: Some(RepairKind::Render),
            problems,
            facts: intended.facts.clone(),
            source: Some(source.as_str().to_string()),
            reason: None,
        });
    }

    // Two records that each state a contract, and disagree: nothing here may pick one. Said before the
    // fallback so the answer names the door that can.
    if !copy_states_nothing_new && !copy_states_everything {
        if let CopyState::Spec(copy) = &copy {
            reasons.push(format!(
                "the graph and the copy beside it state different contracts ({}), and a repair never \
                 chooses between two records — state the contract you mean through \
                 `idf_component_spec`",
                spec_disagreements(&spec, copy.as_ref()).join("; ")
            ));
        }
    }
    if stored.is_some() && matches!(&copy, CopyState::Broken(_)) {
        reasons.push(
            "the copy beside it is not this component's spec, so it is the copy that has to be \
             corrected or removed — nothing here writes over a record nobody can read"
                .to_string(),
        );
    }
    if reasons.is_empty() {
        reasons.push(format!(
            "the record cannot be corrected from what the tree and the corpus hold — {}",
            problems.join("; ")
        ));
    }
    Ok(outcome(
        RepairVerdict::Refused,
        None,
        problems,
        Some(reasons.join("; ")),
    ))
}

/// **Is `spec` a record that can be written?** — the checks every correction runs after it has been
/// made rather than before, because an outcome of `repaired` has to mean the record can be followed
/// *now*: the documents, the kind the manifest states, and the vocabulary its roles come from.
fn corrected_problems(root: &Path, spec: &ComponentSpec) -> Result<(), String> {
    let remaining = provenance_problems(root, spec);
    if !remaining.is_empty() {
        return Err(format!(
            "correcting the record would not make it followable: {}",
            remaining.join("; ")
        ));
    }
    spec.validate()?;
    component_persist::check_kind(root, spec)
}

/// Whether the newest recorded edit run for `ident` was **kept** — the same `success` flag
/// [`component_status`](super::component_status) reads, asked of the same one-record read.
///
/// A refusal answers `false` (its files were put back) and a component no fill has run for has no run
/// at all, so only a kept run beside a spec that never became [`ComponentSource::Filled`] is the
/// `record_undecided` state a repair may correct.
async fn last_edit_kept(
    mg_tx: &mpsc::Sender<MemoryGraphMessage>,
    root: &Path,
    ident: &str,
) -> bool {
    edit_history::component_edit_history(mg_tx, &root.to_string_lossy(), ident, 1)
        .await
        .into_iter()
        .next()
        .and_then(|record| record["success"].as_bool())
        .unwrap_or(false)
}

/// Every component of `root` — or the one `only` names — repaired, one at a time.
///
/// A walk rather than a batch: each component is its own record with its own answer, and one refusal
/// is a finding about that spec, not a reason to leave the rest broken. The framework is not in the
/// walk's population ([`is_framework_component`]) — its spec was never this library's to correct, and
/// three refusals on every clean library would report a problem nobody has. Asked for one by name it
/// is refused, which is [`repair_component`]'s answer and not a silence.
pub async fn repair_components(
    mg_tx: &mpsc::Sender<MemoryGraphMessage>,
    root: &Path,
    only: Option<&str>,
) -> Result<Vec<RepairOutcome>, String> {
    let library = edit_history::library_name(&root.to_string_lossy());
    let mut outcomes = Vec::new();
    match only {
        Some(name) => {
            outcomes.push(repair_component(mg_tx, root, &library, &ident_of(name)).await?)
        }
        None => {
            for name in components_of(root) {
                if !is_framework_component(&name) {
                    outcomes.push(repair_component(mg_tx, root, &library, &name).await?);
                }
            }
        }
    }
    Ok(outcomes)
}

/// The `root` a component verb was asked about, or the vendored library — the default every one of
/// them shares (`idf_component_edit`, `idf_component_history`, the audit and the repair): a chat turn
/// is never told a machine path, and the vendored library is where the app's components live.
pub fn requested_root(args: &serde_json::Value) -> String {
    args.get("root")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| crate::library::library_root().display().to_string())
}

/// The one component a verb names, if it names one — trimmed, and empty treated as unnamed so a
/// dialog that sends `""` reads as "all of them" rather than as a component called nothing.
pub fn requested_name(args: &serde_json::Value) -> Option<&str> {
    args.get("name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|v| !v.is_empty())
}

/// **What the audit answers** — the structure both callers hand back: the tool router for a model's
/// `idf_component_audit` and the coordinator for the sheet's `idf-component/audit`.
///
/// It lives beside the check rather than in either caller, because a model's tool call and a button
/// must not be able to describe one tree two ways. Which **graph** is read stays the caller's choice
/// ([`audit_components`] takes it): a library nobody has opened is read from the library's own store,
/// which is a store the build manager does not hold.
pub async fn audit_answer(
    mg_tx: &mpsc::Sender<MemoryGraphMessage>,
    args: &serde_json::Value,
) -> serde_json::Value {
    let root = requested_root(args);
    let only = requested_name(args);
    match audit_components(mg_tx, Path::new(&root), only).await {
        Ok(audited) => {
            let components = audited.len();
            let problems: usize = audited.iter().map(|c| c.problems.len()).sum();
            serde_json::json!({
                "root": root,
                "audited": components,
                "problems": problems,
                "components": audited,
            })
        }
        Err(e) => serde_json::json!({ "error": format!("idf_component_audit: {e}") }),
    }
}

/// **What a repair answers** — the counts the sheet draws, and one outcome per component whichever
/// graph the caller read ([`repair_answer`]'s doc in [`audit_answer`] applies here too).
///
/// A refusal is counted, not raised: it is an answer about a component, and `refused` beside
/// `repaired: 0` is what says nothing was written.
pub async fn repair_answer(
    mg_tx: &mpsc::Sender<MemoryGraphMessage>,
    args: &serde_json::Value,
) -> serde_json::Value {
    let root = requested_root(args);
    let only = requested_name(args);
    match repair_components(mg_tx, Path::new(&root), only).await {
        Ok(outcomes) => {
            let count =
                |verdict: RepairVerdict| outcomes.iter().filter(|o| o.outcome == verdict).count();
            serde_json::json!({
                "root": root,
                "repaired": count(RepairVerdict::Repaired),
                "refused": count(RepairVerdict::Refused),
                "clean": count(RepairVerdict::Clean),
                "components": outcomes,
            })
        }
        Err(e) => serde_json::json!({ "error": format!("idf_component_repair: {e}") }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build::idf_projects::component_kind_line;

    /// A library tree holding `components/<name>/CMakeLists.txt` for each entry, stating its kind.
    fn library_with(components: &[(&str, ComponentKind)]) -> tempfile::TempDir {
        let root = tempfile::tempdir().expect("a temp dir");
        for (name, kind) in components {
            let dir = root.path().join("components").join(name);
            std::fs::create_dir_all(&dir).expect("the component's directory");
            std::fs::write(
                dir.join("CMakeLists.txt"),
                format!("{}\n", component_kind_line(*kind)),
            )
            .expect("the manifest");
        }
        root
    }

    /// Render `spec` beside its component — the write every door that stores a spec makes, so a
    /// fixture with a record in the graph and a copy in the tree is the state the app leaves.
    fn render(root: &Path, spec: &ComponentSpec) {
        component_persist::write_component_spec_file(root, &spec.name, spec).expect("rendered");
    }

    /// A driver whose record can be followed: its own part, its own document, a device on a bus.
    fn sps30() -> ComponentSpec {
        ComponentSpec {
            name: "sps30".to_string(),
            kind: ComponentKind::Driver,
            description: "Read PM2.5 from the SPS30 over I2C.".to_string(),
            invariants: vec!["a failed checksum is a reading, not an exception".to_string()],
            device: Some(ComponentDevice {
                part: "sps30".to_string(),
                bus: "i2c".to_string(),
                address: Some("0x69".to_string()),
            }),
            provides: vec!["sensing.particulate".to_string()],
            facts: vec![FactRef {
                corpus: "device-facts".to_string(),
                source: "sps30.md".to_string(),
            }],
            kconfig: Vec::new(),
            seam: None,
            host_test_requires: Vec::new(),
        }
    }

    /// **A copy rendered from the record agrees with it** — the state every door that stores a spec
    /// leaves, and the one the check has to accept so its findings mean something.
    #[test]
    fn a_record_that_matches_its_rendered_copy_disagrees_about_nothing() {
        let tree = library_with(&[("sps30", ComponentKind::Driver)]);
        render(tree.path(), &sps30());

        assert_eq!(
            record_disagreements(tree.path(), "sps30", &sps30()),
            Vec::<String>::new()
        );
        assert!(problems(tree.path(), "sps30", &sps30()).is_empty());
    }

    /// **The `sd_card` structure**: the graph holds the add's early stub — a driver with no device and no
    /// document — while the copy beside it holds the contract a fill wrote. Nothing compared the two,
    /// so the row read as a stub for as long as the graph said so; now the disagreement is the finding,
    /// and the copy states everything the stub does, which is what lets a repair adopt it.
    #[test]
    fn a_record_the_tree_has_outgrown_is_reported_against_the_copy() {
        let tree = library_with(&[("sps30", ComponentKind::Driver)]);
        render(tree.path(), &sps30());

        let stub = ComponentSpec::new("sps30", ComponentKind::Driver);
        let reported = record_disagreements(tree.path(), "sps30", &stub);
        assert!(
            reported.iter().any(|s| s.contains("no device")),
            "the missing device has to be named: {reported:?}"
        );
        assert!(
            reported
                .iter()
                .any(|s| s.contains("stands on the documents nothing")),
            "the missing document has to be named: {reported:?}"
        );

        // The direction the repair adopts on: the copy says everything the stub does, and the stub
        // does not say everything the copy does.
        assert!(states_everything(&sps30(), &stub));
        assert!(!states_everything(&stub, &sps30()));
    }

    /// **Two contracts that disagree are reported field by field** — one sentence each, so a person
    /// reading a tooltip does not have to diff two files, and neither direction covers the other, so
    /// no repair may pick one.
    #[test]
    fn two_contracts_that_differ_are_reported_field_by_field() {
        let tree = library_with(&[("sps30", ComponentKind::Driver)]);
        let mut copy = sps30();
        copy.description = "Read PM10 from the SPS30.".to_string();
        render(tree.path(), &copy);

        let reported = record_disagreements(tree.path(), "sps30", &sps30());
        assert_eq!(reported.len(), 1, "{reported:?}");
        assert!(reported[0].contains("as its description"), "{reported:?}");
        assert!(reported[0].contains("Read PM2.5"), "{reported:?}");
        assert!(reported[0].contains("Read PM10"), "{reported:?}");

        assert!(
            !states_everything(&sps30(), &copy) && !states_everything(&copy, &sps30()),
            "each states something the other contradicts"
        );
    }

    /// **A requirement is a field like any other on the page**, and the one a person is least likely to
    /// notice going stale: the copy beside the component would name a stack the record does not, and
    /// nothing else in the build reads both.
    #[test]
    fn two_records_that_differ_about_a_requirement_are_reported() {
        let tree = library_with(&[("sps30", ComponentKind::Driver)]);
        let mut copy = sps30();
        copy.kconfig = vec!["CONFIG_SPS30_ENABLED=y".to_string()];
        render(tree.path(), &copy);

        let reported = record_disagreements(tree.path(), "sps30", &sps30());
        assert_eq!(reported.len(), 1, "{reported:?}");
        assert!(reported[0].contains("sdkconfig lines"), "{reported:?}");
        assert!(
            reported[0].contains("CONFIG_SPS30_ENABLED=y"),
            "{reported:?}"
        );
        assert!(
            reported[0].contains("nothing"),
            "the record states none: {reported:?}"
        );

        // The copy states everything the record does, so a repair may adopt it rather than ask.
        assert!(
            states_everything(&copy, &sps30()),
            "the copy is the fuller record"
        );
        assert!(
            !states_everything(&sps30(), &copy),
            "and not the other way round"
        );
    }

    /// The seam names a header, a `main/` and a unit's own test all spell, so a copy that fakes it
    /// differently is a test build for a class nobody wrote. The sentence carries all seven names,
    /// because any one of them drifting is the same finding.
    #[test]
    fn a_copy_that_names_another_host_is_reported_against_the_record() {
        let tree = library_with(&[("ble", ComponentKind::Library)]);
        let mut record = ComponentSpec::new("ble", ComponentKind::Library);
        record.description = "A BLE GATT peripheral.".to_string();
        record.seam = Some(ComponentSeam {
            include: "ble_host.hpp".to_string(),
            type_name: "ble::Host".to_string(),
            param: "host".to_string(),
            member: "host_".to_string(),
            fake_type: "ble::test::FakeHost".to_string(),
            real_include: "ble_nimble.hpp".to_string(),
            real_type: "ble::NimbleHost".to_string(),
        });
        let mut copy = record.clone();
        copy.seam.as_mut().unwrap().fake_type = "ble::test::FakeOther".to_string();
        render(tree.path(), &copy);

        let reported = record_disagreements(tree.path(), "ble", &record);
        assert_eq!(reported.len(), 1, "{reported:?}");
        assert!(
            reported[0].contains("fake ble::test::FakeHost"),
            "the record's own fake: {reported:?}"
        );
        assert!(
            reported[0].contains("fake ble::test::FakeOther"),
            "and the copy's: {reported:?}"
        );
    }

    /// A copy that is there but is not a spec is the finding as it stands: a record nobody can parse
    /// is a record nobody can follow, and a repair must not render over what it cannot read.
    #[test]
    fn a_copy_that_is_not_a_spec_is_reported_as_it_stands() {
        let tree = library_with(&[("sps30", ComponentKind::Driver)]);
        std::fs::write(
            tree.path()
                .join("components/sps30")
                .join(component_persist::COMPONENT_SPEC_FILE),
            "name: sps30\nkind: rotary\n",
        )
        .expect("a copy that will not parse");

        let reported = record_disagreements(tree.path(), "sps30", &sps30());
        assert_eq!(reported.len(), 1, "{reported:?}");
        assert!(
            reported[0].contains("is not a component spec"),
            "{reported:?}"
        );
    }

    /// A copy naming another component is not this component's record, whatever it says about the
    /// documents — the directory is the identity.
    #[test]
    fn a_copy_that_names_another_component_is_reported() {
        let tree = library_with(&[("sps30", ComponentKind::Driver)]);
        std::fs::write(
            tree.path()
                .join("components/sps30")
                .join(component_persist::COMPONENT_SPEC_FILE),
            "name: bme280\nkind: driver\n",
        )
        .expect("another component's copy");

        let reported = record_disagreements(tree.path(), "sps30", &sps30());
        assert_eq!(reported.len(), 1, "{reported:?}");
        assert!(reported[0].contains("names 'bme280'"), "{reported:?}");
    }

    /// **A component with no rendered copy disagrees about nothing.** The graph is authority, and a
    /// projection nobody has written is not a second opinion — otherwise every component whose copy a
    /// failed write left out would read as broken rather than as unrendered.
    #[test]
    fn a_component_with_no_rendered_copy_disagrees_about_nothing() {
        let tree = library_with(&[("sps30", ComponentKind::Driver)]);
        assert_eq!(
            record_disagreements(tree.path(), "sps30", &sps30()),
            Vec::<String>::new()
        );
    }

    /// **A record that states what the catalogue states disagrees about nothing** — the state every door
    /// that seeds a spec from a row leaves, and the one the check has to accept so its findings mean
    /// something. Asserted through `spec_from_row` rather than a hand-written spec, so the projection
    /// and the check are pinned to one another: a field the projection stopped carrying would fail here
    /// rather than silently stop being compared.
    #[test]
    fn a_record_that_states_the_catalogues_requirements_disagrees_about_nothing() {
        let row = component_rows::row_for("ble").expect("the table describes ble");
        assert_eq!(
            catalogue_disagreements(&component_rows::spec_from_row(row)),
            Vec::<String>::new()
        );
    }

    /// **A record the catalogue has outgrown is reported field by field** — one sentence per requirement
    /// the build applies, each naming both sides, so a person reading a tooltip does not have to diff a
    /// row in code against a file on disk. The direction matters: the sentence says what the *row*
    /// requires, because the row is what the scaffold writes into the build.
    #[test]
    fn a_record_that_states_other_requirements_is_reported_field_by_field() {
        // Written before the row stated its requirement: a library, described and silent about all three.
        let stale = ComponentSpec::new("ble", ComponentKind::Library);
        let reported = catalogue_disagreements(&stale);
        assert_eq!(reported.len(), 3, "{reported:?}");
        assert!(
            reported[0].contains("CONFIG_BT_NIMBLE_ENABLED=y"),
            "the sentence names what the row requires: {reported:?}"
        );
        assert!(
            reported[0].starts_with("requires the sdkconfig lines nothing"),
            "and what the record states: {reported:?}"
        );
        assert!(
            reported[1].contains("is handed no host seam"),
            "{reported:?}"
        );
        assert!(reported[2].contains("flatbuffers/include"), "{reported:?}");
    }

    /// **The catalogue is part of the check, not a second one.** `provenance_problems` is what the
    /// shipped-spec test, the audit and the row's mark all read, so a requirement reported here is a
    /// requirement they all report — one answer, in one list, in the same words.
    #[test]
    fn the_check_reports_the_requirement_beside_the_tree_and_the_corpus() {
        let tree = library_with(&[("ble", ComponentKind::Library)]);
        let stale = ComponentSpec::new("ble", ComponentKind::Library);
        let reported = provenance_problems(tree.path(), &stale);
        assert_eq!(reported.len(), 3, "{reported:?}");
        assert!(
            reported.iter().all(|s| s.contains("catalogue's row")),
            "every finding is the catalogue's: {reported:?}"
        );
        assert_eq!(problems(tree.path(), "ble", &stale), reported);
    }

    /// **A component the table does not describe disagrees with nothing.** No row means no second
    /// opinion: a library's own component states its own requirement, and the check must not read the
    /// catalogue's silence about it as an answer.
    #[test]
    fn a_component_the_catalogue_does_not_describe_disagrees_about_nothing() {
        let mut mine = ComponentSpec::new("probe", ComponentKind::Library);
        mine.kconfig = vec!["CONFIG_PROBE_ENABLED=y".to_string()];
        mine.host_test_requires = vec!["probe/include".to_string()];
        assert_eq!(catalogue_disagreements(&mine), Vec::<String>::new());
    }
}
