// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! **Reconcile every component's record with the tree it lives in** — audit, repair, audit again.
//!
//! A component's contract is written twice: the graph, which every flow reads, and the rendered
//! `SPIRE.component.yaml` beside its code, which is the record a person opens. Nothing compared them
//! until the standing check did
//! ([`record_disagreements`](spire_esp32::subsystems::project::component_provenance::record_disagreements)) —
//! `sd_card` read as an early stub while its copy held the contract a fill had written, and no read in
//! the app ever put the two side by side. And nothing corrected the disagreement except the one repair
//! ([`repair_component`](spire_esp32::subsystems::project::component_provenance::repair_component)),
//! which tries the documents, then the tree's own record, then the decision a kept fill never landed,
//! and refuses rather than choosing between two records that each state a contract.
//!
//! This example is the tree-wide door to both: the same `audit_components` / `repair_components` the
//! sheet's audit and repair buttons call, over the library at `SPIRE_IDF_ROOT`. It writes nothing
//! unless `SPIRE_REPAIR=1`, and then only through that one repair — one correction per component per
//! run, so a component that needs two is clean after two runs.
//!
//! # Running it
//!
//! Read-only, and safe against a **copy** of the store while the app is running:
//!
//! ```text
//! cp -R idf/.spire/data /tmp/spire-reconcile/data
//! SPIRE_DATA_DIR=/tmp/spire-reconcile/data \
//!   cargo run -p spire-esp32 --example reconcile_component_specs
//! ```
//!
//! To write the real store, **the Spire app must be quit first** (it holds `wal.log`):
//!
//! ```text
//! SPIRE_REPAIR=1 cargo run -p spire-esp32 --example reconcile_component_specs
//! ```
//!
//! `SPIRE_IDF_ROOT` overrides the project root, `SPIRE_DATA_DIR` the graph directory (both default to
//! the repository's own `idf/`).

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use spire_core::actors::{Actor, MemoryGraphActor, MemoryGraphMessage};
use spire_esp32::build::edit_history::library_name;
use spire_esp32::subsystems::project::component_provenance::{
    audit_components, repair_components, RepairKind, RepairVerdict, SpecOrigin,
};
use tokio::sync::{mpsc, oneshot};

#[tokio::main]
async fn main() -> Result<()> {
    let idf = idf_root()?;
    let data_dir = data_dir(&idf);
    let write = std::env::var("SPIRE_REPAIR").is_ok_and(|v| v != "0" && !v.is_empty());

    println!(
        "library  {}  ({})",
        library_name(&idf.to_string_lossy()),
        idf.display()
    );
    println!("graph    {}", data_dir.display());
    println!(
        "mode     {}",
        if write {
            "REPAIR, then audit (writes; the Spire app must not be running)"
        } else {
            "audit only (read-only)"
        }
    );
    println!();

    let (tx, rx) = mpsc::channel(64);
    let _graph = MemoryGraphActor::new().spawn(rx);
    let (reply, reply_rx) = oneshot::channel();
    tx.send(MemoryGraphMessage::Initialize {
        data_dir: data_dir.clone(),
        reply_to: reply,
    })
    .await
    .context("send Initialize to the graph")?;
    reply_rx
        .await
        .context("Initialize reply")?
        .context("the graph did not initialize")?;

    if write {
        let outcomes = repair_components(&tx, &idf, None)
            .await
            .map_err(anyhow::Error::msg)?;
        for outcome in &outcomes {
            match outcome.outcome {
                RepairVerdict::Clean => {}
                RepairVerdict::Repaired => println!(
                    "  {:<16} repaired  {} (door {})",
                    outcome.component,
                    repair_name(outcome.repair),
                    outcome.source.as_deref().unwrap_or("?")
                ),
                RepairVerdict::Refused => println!(
                    "  {:<16} REFUSED   {}",
                    outcome.component,
                    outcome.reason.as_deref().unwrap_or("no reason given")
                ),
            }
        }
        let count =
            |verdict: RepairVerdict| outcomes.iter().filter(|o| o.outcome == verdict).count();
        println!(
            "{} repaired, {} refused, {} clean",
            count(RepairVerdict::Repaired),
            count(RepairVerdict::Refused),
            count(RepairVerdict::Clean)
        );

        // Make the writes durable now rather than at the debounced checkpoint: the audit below — and
        // an app started straight after this process exits — must see them.
        let (reply, reply_rx) = oneshot::channel();
        tx.send(MemoryGraphMessage::Sync { reply_to: reply })
            .await
            .context("send Sync to the graph")?;
        reply_rx
            .await
            .context("Sync reply")?
            .context("the graph did not checkpoint")?;
        println!();
    }

    // The same read the row's provenance mark is drawn from: a repair that left a problem is not one,
    // and an audit that did not name it would be the silence this example exists to end.
    let audited = audit_components(&tx, &idf, None)
        .await
        .map_err(anyhow::Error::msg)?;
    let mut problems = 0usize;
    let mut shipped = 0usize;
    let mut leftovers = 0usize;
    for component in &audited {
        if component.origin == SpecOrigin::Shipped {
            shipped += 1;
            // A spec for a shipped component is a leftover rather than a record this library decides
            // — said, because it should not be there, and never a failure of this walk: the repair
            // refuses the framework by name, so counting it would report a problem nothing can settle.
            if !component.problems.is_empty() {
                leftovers += 1;
                println!(
                    "  {:<16} shipped — a spec is beside it, which is a leftover rather than this \
                     library's record",
                    component.component
                );
            }
            continue;
        }
        for problem in &component.problems {
            problems += 1;
            eprintln!(
                "  {} ({}): {problem}",
                component.component,
                component.origin.as_str()
            );
        }
    }
    println!(
        "{} asked, {shipped} shipped ({leftovers} with a leftover spec), {problems} problem(s)",
        audited.len()
    );
    if problems == 0 {
        Ok(())
    } else {
        anyhow::bail!("{problems} problem(s) no repair could settle — see above")
    }
}

/// Which correction ran, in the words the answer uses.
fn repair_name(repair: Option<RepairKind>) -> &'static str {
    match repair {
        Some(RepairKind::Requirements) => "requirements",
        Some(RepairKind::Facts) => "facts",
        Some(RepairKind::Adopt) => "adopt",
        Some(RepairKind::Decide) => "decide",
        Some(RepairKind::Render) => "render",
        None => "-",
    }
}

/// The project root: `SPIRE_IDF_ROOT`, or the repository's own `idf/`.
fn idf_root() -> Result<PathBuf> {
    if let Ok(root) = std::env::var("SPIRE_IDF_ROOT") {
        return Ok(PathBuf::from(root));
    }
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
    let idf = repo.join("idf");
    if !idf.join("components").is_dir() {
        anyhow::bail!(
            "{} has no components directory — set SPIRE_IDF_ROOT to the IDF project root",
            idf.display()
        );
    }
    Ok(idf)
}

/// The graph directory: `SPIRE_DATA_DIR`, or `<root>/.spire/data`.
fn data_dir(idf: &Path) -> PathBuf {
    std::env::var("SPIRE_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| idf.join(".spire").join("data"))
}
