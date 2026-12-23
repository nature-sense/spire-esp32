// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! **Revise a component's contract** — the `idf_component_spec` door, from a shell.
//!
//! `idf_component_spec` (the component pane's **Contract** card to a person) is the one door that
//! rewrites a record's prose and promises: `idf_component_edit` writes code against the contract and
//! cannot change it. Its handler is a coordinator method, which makes it awkward to reach on a
//! machine whose app is not up — and a record whose `description` is wrong is exactly the situation
//! this is for. This drives the **same** [`revise_component_spec`] the tool router and the
//! coordinator call, so what it writes is the door's own write: the spec stored in the graph, the
//! decision recorded, and `SPIRE.component.yaml` re-rendered from the graph in the same call, which
//! is what keeps the projection honest rather than a second record to compare against.
//!
//! Nothing is reimplemented here: the fields, their validation (`check_kind`, `validate`) and the
//! answer are the handler's.
//!
//! # Running it
//!
//! **The Spire app must be quit first** — the library's graph lives at `<root>/.spire/data` and a
//! running app would checkpoint its own in-memory copy over this write.
//!
//! ```text
//! cargo run -p spire-esp32 --example revise_component_spec -- sen66 --description-file /tmp/desc.txt
//! cargo run -p spire-esp32 --example revise_component_spec -- sen66 --description 'the one sentence'
//! cargo run -p spire-esp32 --example revise_component_spec -- --args-file /tmp/args.json
//! ```
//!
//! `--args-file` is the tool's own argument object (`name`, `description`, `invariants`, `roles`,
//! `facts`, `part`, `bus`, `address`), so every field the door can revise is reachable; the
//! description flags are the common case without a JSON file to escape. `SPIRE_IDF_ROOT` overrides
//! the project root when it is not the repository's own `idf/`.
//!
//! Re-running is safe: the same spec re-ratifies its record with the next version and the rendered
//! file is rewritten from the same graph.

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use spire_core::actors::{Actor, MemoryGraphActor, MemoryGraphMessage};
use spire_esp32::build::edit_history::library_name;
use spire_esp32::subsystems::project::component_persist::revise_component_spec;
use tokio::sync::{mpsc, oneshot};

#[tokio::main]
async fn main() -> Result<()> {
    let args = arguments()?;
    let root = idf_root()?;
    let data_dir = root.join(".spire").join("data");
    let library = library_name(&root.to_string_lossy());
    let name = args
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();

    println!("component {name}");
    println!("library   {library}  ({})", root.display());
    println!("graph     {}", data_dir.display());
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

    // The door's own body, with the root spelled out so the answer names the store it wrote.
    let mut args = args;
    if let Some(object) = args.as_object_mut() {
        object.insert(
            "root".to_string(),
            serde_json::json!(root.to_string_lossy()),
        );
    }
    let answer = revise_component_spec(&tx, &args).await;

    // Make the write durable now rather than at the debounced checkpoint: a reader that starts
    // straight after this process exits must see it.
    let (reply, reply_rx) = oneshot::channel();
    tx.send(MemoryGraphMessage::Sync { reply_to: reply })
        .await
        .context("send Sync to the graph")?;
    reply_rx
        .await
        .context("Sync reply")?
        .context("the graph did not checkpoint")?;

    if let Some(error) = answer.get("error").and_then(|v| v.as_str()) {
        eprintln!("{error}");
        std::process::exit(1);
    }
    println!("{}", serde_json::to_string_pretty(&answer)?);
    Ok(())
}

/// The tool's argument object, from `--args-file` or from the flags.
fn arguments() -> Result<serde_json::Value> {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if let Some(path) = flag_value(&argv, "--args-file") {
        let text = std::fs::read_to_string(&path).with_context(|| format!("read {path}"))?;
        let mut value: serde_json::Value =
            serde_json::from_str(&text).with_context(|| format!("parse {path}"))?;
        if !value.is_object() {
            bail!("{path} is not a JSON object of idf_component_spec arguments");
        }
        // The component can still be named on the command line, as it can be for the flags.
        if !value.get("name").is_some_and(|v| v.is_string()) {
            if let Some(name) = positional(&argv) {
                value["name"] = serde_json::json!(name);
            }
        }
        return Ok(value);
    }
    let Some(name) = positional(&argv) else {
        bail!(
            "usage: revise_component_spec <component> [--description <text> | --description-file <path>]\n\
             \x20      revise_component_spec --args-file <path>"
        );
    };
    let mut args = serde_json::json!({ "name": name });
    if let Some(description) = flag_value(&argv, "--description") {
        args["description"] = serde_json::json!(description);
    } else if let Some(path) = flag_value(&argv, "--description-file") {
        let text = std::fs::read_to_string(&path).with_context(|| format!("read {path}"))?;
        // The file is the prose; a trailing newline a shell or an editor added is not part of it.
        args["description"] = serde_json::json!(text.trim_end());
    }
    Ok(args)
}

/// The value a flag was given, in either `--flag value` or `--flag=value` form.
fn flag_value(argv: &[String], flag: &str) -> Option<String> {
    let mut iter = argv.iter();
    while let Some(arg) = iter.next() {
        if arg == flag {
            return iter.next().cloned();
        }
        if let Some(value) = arg.strip_prefix(flag).and_then(|v| v.strip_prefix('=')) {
            return Some(value.to_string());
        }
    }
    None
}

/// The first argument that is neither a flag nor a flag's value: the component's name.
fn positional(argv: &[String]) -> Option<String> {
    let mut iter = argv.iter();
    while let Some(arg) = iter.next() {
        if arg == "--description" || arg == "--description-file" || arg == "--args-file" {
            iter.next();
            continue;
        }
        if arg.starts_with('-') {
            continue;
        }
        return Some(arg.clone());
    }
    None
}

/// The project root: `SPIRE_IDF_ROOT`, or the repository's own `idf/`.
fn idf_root() -> Result<PathBuf> {
    if let Ok(root) = std::env::var("SPIRE_IDF_ROOT") {
        return Ok(PathBuf::from(root));
    }
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
    let idf = repo.join("idf");
    if !idf.join("components").is_dir() {
        bail!(
            "{} has no components directory — set SPIRE_IDF_ROOT to the IDF project root",
            idf.display()
        );
    }
    Ok(idf)
}
