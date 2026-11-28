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
//! # Repair is deterministic, or it is a refusal
//!
//! [`repaired_facts`] is not a search: the part's own document is computable from the part
//! (`ident_of(part) + ".md"`), so a repair either finds it in the corpus or refuses. Nothing here
//! asks a model, and nothing here invents prose — a spec whose *description* is wrong is a revision
//! (`idf_component_spec`), which is the door that takes an author's words.

use std::path::Path;

use serde::Serialize;
use spire_core::subsystems::graph::memory_graph::MemoryGraphMessage;
use tokio::sync::mpsc;

use super::component_persist;
use super::component_spec::{self, ComponentSource, ComponentSpec, FactRef};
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

/// Every way `spec` disagrees with the tree at `root` and the corpus this build ships, as sentences a
/// person can act on. Empty means the record can be followed.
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

    problems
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

/// One component as an audit read it: what was read, and every way it cannot be followed.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AuditedComponent {
    pub component: String,
    pub origin: SpecOrigin,
    pub problems: Vec<String>,
}

/// What a repair did about one component.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RepairVerdict {
    /// Nothing was wrong, so nothing was written.
    Clean,
    /// The provenance was corrected: the part's own document, nothing beside it.
    Repaired,
    /// It cannot be repaired from what the tree and the corpus hold, and nothing was written.
    Refused,
}

/// One component as a repair answered for it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RepairOutcome {
    pub component: String,
    pub outcome: RepairVerdict,
    /// What was wrong with it, in the words [`provenance_problems`] uses.
    pub problems: Vec<String>,
    /// The documents it now records — empty unless the outcome is [`RepairVerdict::Repaired`].
    pub facts: Vec<FactRef>,
    /// The door the record came through, preserved: a repair corrects a record, it does not decide a
    /// new one. `None` when nothing was read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// Why it was refused, when it was.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// **What `name`'s spec says, and every way it cannot be followed.**
///
/// Reads the graph first and the rendered copy second, never the other way round: the copy is a
/// projection, and a second opinion beside the store is how a drift goes unnoticed. A component with
/// neither is [`SpecOrigin::Implied`] with no problems — nobody has described it, which is the add's
/// business rather than an audit's finding.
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
            problems: provenance_problems(root, &spec),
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

/// **Correct `name`'s provenance, or say why it cannot be corrected** — the one repair.
///
/// The rules, in the order they matter:
///
/// 1. **The framework is not this library's record.** `toolkit`, `ramen` and `actors` are shipped
///    complete with the template, so there is nothing here to correct and nothing to read: refused by
///    name ([`crate::build::idf_projects::framework_record_refusal`]), before the store is touched.
/// 2. **A repair corrects a record; it does not mint one.** A component with no stored spec and no
///    rendered copy is [`RepairVerdict::Refused`] — filling a library's blanks is `idf_add_component`
///    and `idf_component_backfill`'s business, and a "fix the drift" walk that decided contracts
///    nobody asked for would be the largest write in the app behind the smallest verb.
/// 3. **The facts are recomputed, never guessed** ([`repaired_facts`]): the part's own document, and
///    nothing beside it. Prose, invariants, roles and the device are left exactly as they are.
/// 4. **A spec with another problem is refused rather than half-repaired.** Fixing the facts of a
///    spec that also disagrees with its manifest would leave a record that still cannot be followed
///    while reporting success, so the check runs again on the corrected spec and a remaining problem
///    is the refusal.
/// 5. **The door is preserved.** A repair is not a new decision: a `filled` component stays `filled`,
///    and a `stub` stays a `stub`. The version only moves because the spec moved, which is the same
///    rule every other write follows ([`component_persist::decide_component_spec`]).
///
/// `Err` is a store failure, not a verdict — every *answer* about a component is an outcome.
pub async fn repair_component(
    mg_tx: &mpsc::Sender<MemoryGraphMessage>,
    root: &Path,
    library: &str,
    name: &str,
) -> Result<RepairOutcome, String> {
    let ident = ident_of(name);
    let outcome =
        |outcome: RepairVerdict, problems: Vec<String>, reason: Option<String>| RepairOutcome {
            component: ident.clone(),
            outcome,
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
            Vec::new(),
            Some(crate::build::idf_projects::framework_record_refusal(&ident)),
        ));
    }

    let stored = component_persist::load_component_spec(mg_tx, library, &ident).await?;
    let spec = match stored {
        Some(spec) => spec,
        None => {
            let file = root
                .join("components")
                .join(&ident)
                .join(component_persist::COMPONENT_SPEC_FILE);
            if !file.is_file() {
                return Ok(outcome(
                    RepairVerdict::Refused,
                    Vec::new(),
                    Some(format!(
                        "components/{ident} has no stored spec and no {} — there is no provenance to \
                         repair",
                        component_persist::COMPONENT_SPEC_FILE
                    )),
                ));
            }
            // Read the copy rather than backfilling it: a backfill would store the spec before this
            // function knows whether it can be repaired, which is a write an outcome of `refused`
            // must not have made.
            let text =
                std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
            let spec =
                match component_spec::parse_yaml(&text) {
                    Ok(spec) => spec,
                    Err(e) => return Ok(outcome(
                        RepairVerdict::Refused,
                        vec![format!(
                            "components/{ident}/{}: {e}",
                            component_persist::COMPONENT_SPEC_FILE
                        )],
                        Some(
                            "the copy beside the component is not a spec, so there is nothing to \
                             correct — write the spec first"
                                .to_string(),
                        ),
                    )),
                };
            if ident_of(&spec.name) != ident {
                return Ok(outcome(
                    RepairVerdict::Refused,
                    vec![format!(
                        "names '{}', but ships in components/{ident}",
                        spec.name.trim()
                    )],
                    Some(
                        "the copy describes a different component, so it is not this one's record"
                            .to_string(),
                    ),
                ));
            }
            let mut spec = spec;
            spec.name = ident.clone();
            spec
        }
    };

    let source = component_persist::load_component_record(mg_tx, library, &ident)
        .await?
        .map(|record| record.decision.source)
        .unwrap_or(ComponentSource::Stated);

    let problems = provenance_problems(root, &spec);
    if problems.is_empty() {
        let mut clean = outcome(RepairVerdict::Clean, Vec::new(), None);
        clean.source = Some(source.as_str().to_string());
        return Ok(clean);
    }

    let facts = match repaired_facts(&spec) {
        Ok(facts) => facts,
        Err(reason) => return Ok(outcome(RepairVerdict::Refused, problems, Some(reason))),
    };
    let mut repaired = spec.clone();
    repaired.facts = facts.clone();
    // The record has to be followable *after* the repair, not merely less wrong: a spec that still
    // disagrees with its manifest is a different problem, and calling this outcome `repaired` would
    // report a fix that did not happen.
    let remaining = provenance_problems(root, &repaired);
    if !remaining.is_empty() {
        return Ok(outcome(
            RepairVerdict::Refused,
            problems,
            Some(format!(
                "correcting the documents would not make the record followable: {}",
                remaining.join("; ")
            )),
        ));
    }
    if let Err(e) = repaired.validate() {
        return Ok(outcome(RepairVerdict::Refused, problems, Some(e)));
    }
    if let Err(e) = component_persist::check_kind(root, &repaired) {
        return Ok(outcome(RepairVerdict::Refused, problems, Some(e)));
    }

    component_persist::store_component_spec(mg_tx, library, &repaired).await?;
    component_persist::decide_component_spec(mg_tx, library, &repaired, source).await?;
    component_persist::write_component_spec_file(root, &ident, &repaired)?;

    Ok(RepairOutcome {
        component: ident,
        outcome: RepairVerdict::Repaired,
        problems,
        facts,
        source: Some(source.as_str().to_string()),
        reason: None,
    })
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

/// **What the audit answers** — the shape both callers hand back: the tool router for a model's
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
