// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! **Retrospective component-spec backfill** — give the components that predate the graph the spec
//! their own tree implies, and render each one's `SPIRE.component.yaml`.
//!
//! The graph is the source of truth and the YAML is its rendered copy, so a file written by hand
//! would be decorative: the first edit would overwrite it from a graph that still held only a name
//! and a kind. This example therefore goes through the same three calls the app's own door uses —
//! `store_component_spec`, `decide_component_spec` and `write_component_spec_file` — so the graph
//! and the file say the same thing afterwards.
//!
//! The prose it writes is not invented here: it is [`component_rows`], the one table of what each
//! component's own headers already say — the kind from `CMakeLists.txt` (re-checked with
//! `check_kind`), the bus from the component's bus header, the capability paths from
//! the capability vocabulary (embedded grammar plus the app's overlay), the description from the header's
//! module doc and the facts from the `device-facts` corpus. The app's `idf_component_backfill` tool
//! reads the same table, so this example and that tool cannot disagree about what a component is.
//!
//! [`component_rows`]: spire_esp32::subsystems::project::component_rows
//!
//! # Running it
//!
//! **The Spire app must be quit first.** Each project's graph lives at `<root>/.spire/data` (a
//! SeleneDB snapshot plus WAL), and a running app would checkpoint its own in-memory copy over these
//! writes.
//!
//! ```text
//! cargo run -p spire-esp32 --example backfill_component_specs
//! SPIRE_IDF_ROOT=/path/to/spire-idf     cargo run -p spire-esp32 --example backfill_component_specs
//! SPIRE_IDF_ROOT=/path/to/sen66-reader  cargo run -p spire-esp32 --example backfill_component_specs
//! ```
//!
//! `SPIRE_IDF_ROOT` overrides the project root when it is not the repository's own `idf/`.
//!
//! Re-running is safe: an unchanged spec re-ratifies its record instead of bumping the version, and
//! the rendered file is rewritten from the same graph.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use spire_core::actors::{Actor, MemoryGraphActor, MemoryGraphMessage};
use spire_esp32::build::edit_history::library_name;
use spire_esp32::subsystems::project::component_persist::{
    check_kind, decide_component_spec, load_component_spec, store_component_spec,
    write_component_spec_file,
};
use spire_esp32::subsystems::project::component_rows::{row_is_here, rows, spec_from_row, Row};
use spire_esp32::subsystems::project::component_spec::ComponentSource;
use tokio::sync::{mpsc, oneshot};

#[tokio::main]
async fn main() -> Result<()> {
    let idf = idf_root()?;
    let data_dir = idf.join(".spire").join("data");
    let library = library_name(&idf.to_string_lossy());

    println!("library  {library}  ({})", idf.display());
    println!("graph    {}", data_dir.display());
    println!("(the Spire app must not be running against this store)");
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

    let mut failures = 0usize;
    let mut skipped = 0usize;
    for row in rows() {
        // A row for a component this project does not have is another project's: skip it, do not
        // fail it. `row_is_here` says which rows belong to the project named by `SPIRE_IDF_ROOT`.
        if !row_is_here(&idf, row) {
            skipped += 1;
            continue;
        }
        match backfill(&tx, &idf, &library, row).await {
            Ok(line) => println!("{line}"),
            Err(e) => {
                failures += 1;
                eprintln!("  FAILED {:<15} {e}", row.name);
            }
        }
    }

    // Make the writes durable now rather than at the debounced checkpoint: a reader that starts
    // straight after this process exits must see them.
    let (reply, reply_rx) = oneshot::channel();
    tx.send(MemoryGraphMessage::Sync { reply_to: reply })
        .await
        .context("send Sync to the graph")?;
    reply_rx
        .await
        .context("Sync reply")?
        .context("the graph did not checkpoint")?;

    // Read every stored spec back: the rendered file is only honest if the graph it was rendered
    // from reconstructs to the same thing.
    let mut mismatches = 0usize;
    if failures == 0 {
        for row in rows() {
            if !row_is_here(&idf, row) {
                continue;
            }
            let expected = spec_from_row(row);
            match load_component_spec(&tx, &library, row.name).await {
                Ok(Some(stored)) if stored == expected => {}
                Ok(Some(stored)) => {
                    mismatches += 1;
                    eprintln!("  MISMATCH {:<15} {stored:?}", row.name);
                }
                Ok(None) => {
                    mismatches += 1;
                    eprintln!(
                        "  MISSING  {:<15} the graph has no spec after the write",
                        row.name
                    );
                }
                Err(e) => {
                    mismatches += 1;
                    eprintln!("  UNREADABLE {:<13} {e}", row.name);
                }
            }
        }
    }

    println!();
    if failures == 0 && mismatches == 0 {
        println!(
            "{} component specs stored, rendered and read back intact ({} rows belong to another project and were skipped).",
            rows().len() - skipped,
            skipped
        );
        Ok(())
    } else {
        anyhow::bail!(
            "{failures} of {} components failed, {mismatches} did not read back",
            rows().len() - skipped
        )
    }
}

async fn backfill(
    mg_tx: &mpsc::Sender<MemoryGraphMessage>,
    idf: &Path,
    library: &str,
    row: &Row,
) -> Result<String> {
    let spec = spec_from_row(row);

    // The manifest is authoritative: a row that disagrees with the component's own CMakeLists.txt is
    // a mistake in this table, and `check_kind` names both sides of the disagreement.
    check_kind(idf, &spec).map_err(anyhow::Error::msg)?;

    let existed = load_component_spec(mg_tx, library, &spec.name)
        .await
        .map_err(anyhow::Error::msg)?
        .is_some();

    store_component_spec(mg_tx, library, &spec)
        .await
        .map_err(anyhow::Error::msg)?;
    let record = decide_component_spec(mg_tx, library, &spec, ComponentSource::Stated)
        .await
        .map_err(anyhow::Error::msg)?;
    let path = write_component_spec_file(idf, &spec.name, &spec).map_err(anyhow::Error::msg)?;

    Ok(format!(
        "  {:<15} {:<8} {:<8} v{}  {}",
        spec.name,
        spec.kind.as_str(),
        if existed { "updated" } else { "created" },
        record.decision.version,
        path.strip_prefix(idf).unwrap_or(&path).display()
    ))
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
