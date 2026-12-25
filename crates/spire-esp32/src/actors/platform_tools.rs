// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! Board-authoring tools — `platform/validate`, `platform/write`, `platforms/reload`,
//! `capabilities/add`.
//!
//! These are the primitives the `board/capture` intent needs to do what used to happen outside the
//! app: turn researched facts into a catalogue entry, check them against the same vocabulary the
//! writer uses, and land them in the graph the rest of the app reads.
//!
//! **The graph is the catalogue** (see `docs/platform-graph-source-of-truth.md`), so every tool that
//! touches it needs the graph and the composer registers it with that exact sender:
//! `platform/write` ([`register_platform_write`](crate::actors::register_platform_write)),
//! `platforms/reload` ([`register_platform_reload`](crate::actors::register_platform_reload)) and
//! `capabilities/add` ([`register_capability_add`](crate::actors::register_capability_add)). Only
//! `platform/validate` is graph-free and registered by
//! [`build_default_registry`](crate::actors::build_default_registry).
//!
//! No tool here writes a file: `platform/write` publishes one entry into the graph,
//! `capabilities/add` writes the vocabulary overlay node, and `platforms/reload` reads both back.
//! `boards/` holds pictures and nothing else.

use crate::capability_vocabulary::{
    malformed_capabilities, seeder_input, unknown_device_roles, unknown_names,
};
use crate::platform::{LibraryHint, Platform};
use serde_json::{json, Value};
use spire_core::actors::tool_providers::ToolHandler;
use spire_core::actors::ToolInfo;
use spire_core::subsystems::graph::memory_graph::MemoryGraphMessage;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::mpsc;

/// The blocks the seeder consumes, read out of a parsed YAML document.
const CAPABILITY_BLOCKS: [&str; 5] = ["capabilities", "realized", "pins", "companions", "devices"];

/// Definitions for the tool that needs no graph (`platform/validate`).
pub fn static_tool_definitions() -> Vec<ToolInfo> {
    vec![
        ToolInfo {
            name: "platform/validate".to_string(),
            description: "Validate a board or chip definition *before* writing it. Pass the YAML \
                          as `yaml` (the document text). Checks the YAML parses, the typed \
                          `Platform` structure is complete (`id`, `name`, `os`), a chip states its \
                          full core set (`family`, `architecture`, `capabilities` and \
                          `library_hints` too — absent fields are named in `missing`), the \
                          catalogue schema rules hold (an unknown field, a board's field on a \
                          chip, an ESP-IDF board restating its chip's build facts, a \
                          `target_triple` naming another chip — either the vendor gcc's spelling \
                          or rustc's is accepted for the right chip), every capability and device \
                          role is in the vocabulary, and every stated capability property matches \
                          its structure (type and `enum` options). \
                          Returns `{ok, missing, refusals, schema_error, parse_error, preview}` — \
                          and, when anything is refused, `vocabulary`: the allowed categories, paths \
                          and structures, so the next attempt can be a correction rather than another \
                          guess. `preview` is exactly what the graph writer would store, so a refusal \
                          here is the same refusal the catalogue would give. Provenance is checked too: a fact \
                          (a `library_hints:` record or a `provenance:` entry) marked `confirmed` must name \
                          its `source`, and one whose origin is stated but unconfirmed is listed in \
                          `unconfirmed` — a state to see, not a refusal."
                .to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "yaml": {
                        "type": "string",
                        "description": "The YAML text to validate"
                    },
                    "kind": {
                        "type": "string",
                        "enum": ["board", "chip"],
                        "description": "Entry kind; inferred from `chip`/`realized`/`devices`/`pins`/`companions` when omitted"
                    }
                }
            }),
        },
    ]
}

/// The definition of `platform/write` — registered separately because the entry it writes lands in
/// the graph, which only the composer has.
pub fn write_tool_definition() -> ToolInfo {
    ToolInfo {
        name: "platform/write".to_string(),
        description:
            "Write a validated board or chip definition into the catalogue. The **graph** \
                      is the record: the entry is published as a graph node with the capability, \
                      pin and device edges it declares and a catalogue version is appended. \
                      Nothing is written to disk — the catalogue is the graph and there is no \
                      file to write. `kind` is the entry's kind \
                      (`board` or `chip`), `content` is the YAML, and `id` defaults to the YAML's \
                      own `id:`. Refuses to write anything `platform/validate` would refuse and \
                      will not replace an entry the catalogue already holds unless \
                      `overwrite: true`. The entry reads back immediately — no `platforms/reload` \
                      is needed for a write."
                .to_string(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "kind": { "type": "string", "enum": ["board", "chip"] },
                "content": { "type": "string", "description": "The YAML text to write" },
                "id": {
                    "type": "string",
                    "description": "Entry id; defaults to the YAML's `id:` and must match it when given"
                },
                "overwrite": {
                    "type": "boolean",
                    "description": "Replace an entry the catalogue already holds (default false)"
                }
            },
            "required": ["kind", "content"]
        }),
    }
}

/// The definition of `platforms/reload` — registered separately because it needs the graph.
pub fn reload_tool_definition() -> ToolInfo {
    ToolInfo {
        name: "platforms/reload".to_string(),
        description:
            "Re-read the platform catalogue and the capability overlay out of the graph. \
                      The graph **is** the catalogue, so there is nothing to import: this reads \
                      what the graph holds back into the process — the catalogue a wizard or a \
                      build resolves against, and the capability additions over the embedded \
                      grammar. It is not what a capture needs — `platform/write` already lands in \
                      the graph and reads back immediately — and startup does the same read. Pass \
                      `board` to get that board's resolved profile back in the same call. A \
                      capability document the grammar refuses comes back as \
                      `vocabulary: {refused: [...]}` rather than a failure."
                .to_string(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "board": {
                    "type": "string",
                    "description": "A board id to resolve after reloading (returns `profile`)"
                }
            }
        }),
    }
}

/// The definition of `capabilities/add` — the graph/tool alternative to editing a vocabulary file.
///
/// Registered beside `platform/write` because the document it writes **is** a graph node: the one
/// `capability_vocabulary` node the overlay lives on.
pub fn add_tool_definition() -> ToolInfo {
    ToolInfo {
        name: "capabilities/add".to_string(),
        description:
            "Add names to the capability vocabulary. The vocabulary's floor is embedded; the \
                      additions a person makes live on a graph node, and this is how they are \
                      written — there is no file to edit. `categories` is a `categories:` document: \
                      add a whole category, a name under a category, or a new option to an \
                      `enum[...]` on a name the grammar already has. Additive only — a retype, a \
                      property the grammar does not name, or anything that would remove or \
                      reinterpret a name is refused whole and changes nothing. The addition merges \
                      into the stored overlay, is installed into the running vocabulary at once (so \
                      `platform/validate`, the role picker and the capture prompt see it \
                      immediately), and needs no restart. Returns `{ok, paths}` — the capability \
                      paths the addition brought into the vocabulary — or `{ok: false, refusals: \
                      [...]}` naming each refused path and property."
                .to_string(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "categories": {
                    "type": "object",
                    "description": "The additions, as a `categories:` document: `{ <category>: { <name>: { <property>: <type spec> } } }`, where a type spec is `str`, `int`, `bool`, `float`, `[T]`, `enum[a, b]` or a nested block"
                }
            },
            "required": ["categories"]
        }),
    }
}

/// The handler for the graph-free tool. `platform/validate` never writes; the one call that does
/// (`platform/write`) is bound to the graph and registered by
/// [`register_platform_write`](crate::actors::register_platform_write).
pub fn static_handler(name: String) -> ToolHandler {
    Arc::new(move |args| {
        let name = name.clone();
        Box::pin(async move {
            match name.as_str() {
                "platform/validate" => validate(&args),
                other => Err(format!("platform tool not handled here: {other}")),
            }
        })
    })
}

/// The `platform/write` handler — bound to the graph the startup phase seeded, the same sender
/// `platforms/reload` is given: the entry a capture writes **is** a graph node, and nothing else.
pub fn write_handler(graph: mpsc::Sender<MemoryGraphMessage>) -> ToolHandler {
    Arc::new(move |args| {
        let graph = graph.clone();
        Box::pin(async move { write(&graph, &args).await })
    })
}

/// The `platforms/reload` handler — bound to the graph the catalogue lives in.
///
/// A **read-back**, not a write: the graph is the catalogue, so reloading is reading what it holds
/// into the process. Two readings, and both are in force for the rest of the call:
///
/// * the vocabulary first, so a capability name added through `capabilities/add` is in force for
///   the profile read below;
/// * then the catalogue, which is what a synchronous lookup (`Platform::from_registry`) answers
///   from.
pub fn reload_handler(graph_tx: mpsc::Sender<MemoryGraphMessage>) -> ToolHandler {
    Arc::new(move |args| {
        let tx = graph_tx.clone();
        Box::pin(async move {
            let vocabulary = crate::capability_overlay::install_and_report(&tx).await;

            let catalogue = crate::platform_catalogue::load_catalogue(&tx).await?;
            let count = catalogue.len();
            crate::platform::Platform::publish_catalogue(catalogue);

            let mut out = json!({ "ok": true, "count": count });
            // Reported only when there is something to say, so a reload with no overlay replies
            // exactly as it did before: additive, never a new key saying "nothing happened".
            match vocabulary {
                Ok(crate::capability_overlay::Overlay::Absent) => {}
                Ok(crate::capability_overlay::Overlay::Installed) => {
                    out["vocabulary"] = json!("installed");
                }
                Ok(crate::capability_overlay::Overlay::Refused(refusals)) => {
                    out["vocabulary"] = json!({ "refused": refusals });
                }
                Err(err) => out["vocabulary"] = json!({ "error": err }),
            }
            if let Some(board) = arg_str(&args, "board") {
                match crate::capabilities::resolved_profile(&tx, &board).await {
                    Ok(profile) => out["profile"] = profile,
                    Err(e) => out["profile_error"] = json!(e.to_string()),
                }
            }
            Ok(out)
        })
    })
}

/// The `capabilities/add` handler — bound to the graph the overlay node lives in.
pub fn add_handler(graph: mpsc::Sender<MemoryGraphMessage>) -> ToolHandler {
    Arc::new(move |args| {
        let graph = graph.clone();
        Box::pin(async move { add_capabilities(&graph, &args).await })
    })
}

/// Fold one `categories:` document into the stored overlay, install it, and report what it added.
///
/// A refusal is the answer, not an error: the caller gets the same refusals
/// [`crate::capability_vocabulary::merged`] produces, every one naming the path and the property,
/// so the next attempt is a correction rather than another guess.
async fn add_capabilities(
    graph: &mpsc::Sender<MemoryGraphMessage>,
    args: &Value,
) -> Result<Value, String> {
    let additions = crate::capability_overlay::additions_from_args(args)?;
    let added = crate::capability_overlay::add(graph, &additions).await?;
    if !added.installed {
        return Ok(json!({
            "ok": false,
            "installed": false,
            "refusals": added.refusals,
        }));
    }
    Ok(json!({
        "ok": true,
        "installed": true,
        "paths": added.paths,
    }))
}

// ============================================================================
// validate
// ============================================================================

fn validate(args: &Value) -> Result<Value, String> {
    let (text, source) = read_input(args)?;
    let hint = arg_str(args, "kind");
    let mut result = validate_text(hint.as_deref(), &text);
    result["source"] = json!(source);
    Ok(result)
}

/// The inline YAML text. `yaml` is the only input: there is no file to read a document from, so a
/// caller that has a document in hand passes it as text.
fn read_input(args: &Value) -> Result<(String, String), String> {
    match arg_str(args, "yaml") {
        Some(yaml) => Ok((yaml, "inline".to_string())),
        None => Err("platform/validate: pass `yaml` (the document text)".to_string()),
    }
}

/// The **same core fields every chip states**, present in the YAML or named in `missing`.
///
/// A chip is silicon, so its entry is a fixed set rather than whatever a capture happened to
/// research: consistency is a fact the validator checks, not a habit the prompt hopes for. The set
/// is the `Platform` fields a chip owns — identity (`id`, `name`), the build world (`os`), the
/// grouping (`family`), the prose the implementation prompt reads (`library_hints`) — plus the
/// silicon's own capabilities, checked separately below and in [`CHIP_REQUIRED_ARCH_FIELDS`].
const CHIP_REQUIRED_FIELDS: [&str; 6] = [
    "id",
    "name",
    "os",
    "family",
    "library_hints",
    "capabilities",
];

/// The `architecture:` members a chip states. `cpu` is the load-bearing one — it becomes
/// `IDF_TARGET` ([`crate::build::idf::idf_chip`]) — and the other three are the target facts the
/// graph carries and the UI shows.
const CHIP_REQUIRED_ARCH_FIELDS: [&str; 4] = ["cpu_family", "cpu", "endian", "target_triple"];

/// The chip fields a document leaves out or leaves empty, **named** so the next attempt can fill
/// them instead of guessing what was wrong.
///
/// The shape is read from the parsed YAML (`doc`), not from the deserialised `Platform`: the struct
/// defaults `architecture`, `family` and `library_hints`, so a serde parse would accept an entry
/// that omitted them — and "accepted" is exactly the drift this check exists to stop.
fn missing_chip_fields(doc: &Value) -> Vec<String> {
    let mut missing = Vec::new();
    for field in CHIP_REQUIRED_FIELDS {
        let present = match field {
            "capabilities" => doc
                .get(field)
                .and_then(Value::as_object)
                .is_some_and(|block| !block.is_empty()),
            // The prose is stated in either spelling the catalogue reads — the record list this
            // crate writes, or the block scalar a seed was written in — and either has to say
            // something: a chip with no hints has not been researched yet.
            "library_hints" => doc
                .get(field)
                .and_then(LibraryHint::from_value)
                .is_some_and(|hints| hints.iter().any(|h| !h.text.trim().is_empty())),
            _ => doc
                .get(field)
                .and_then(Value::as_str)
                .is_some_and(|value| !value.trim().is_empty()),
        };
        if !present {
            missing.push(field.to_string());
        }
    }
    for field in CHIP_REQUIRED_ARCH_FIELDS {
        let present = doc
            .get("architecture")
            .and_then(|architecture| architecture.get(field))
            .and_then(Value::as_str)
            .is_some_and(|value| !value.trim().is_empty());
        if !present {
            missing.push(format!("architecture.{field}"));
        }
    }
    missing
}

/// Validate one document and return the diagnostic the tool surfaces.
///
/// This is the same check the seeder performs, in the same order: a YAML syntax error, then the
/// typed `Platform` structure, then the catalogue schema ([`Platform::validate_doc`] — the same
/// own rules, so a document this tool refuses is one `Platform::load` refuses too), then the
/// vocabulary. A **chip** is also held to its core field set ([`missing_chip_fields`]). The
/// `preview` is the seeder's own input ([`seeder_input`]), so a value the model inspects here is
/// the value the graph will hold.
fn validate_text(kind_hint: Option<&str>, text: &str) -> Value {
    let doc: Value = match serde_yaml::from_str(text) {
        Ok(doc) => doc,
        Err(e) => {
            return json!({
                "ok": false,
                "kind": kind_hint,
                "id": Value::Null,
                "name": Value::Null,
                "parse_error": e.to_string(),
                "schema_error": Value::Null,
                "missing": [],
                "refusals": [],
                "unconfirmed": [],
                "preview": Value::Null,
            });
        }
    };

    let kind = entry_kind(&doc, kind_hint);
    // The loader's own deserialisation: a missing `os` (or a malformed `architecture`) makes
    // `Platform::load` refuse the file, so it is refused here first, before any other check.
    let parsed = serde_yaml::from_str::<Platform>(text);
    let schema_error = parsed.as_ref().err().map(|e| e.to_string());

    // The loader's schema rules — unknown field, board field on a chip, build facts restated on an
    // ESP-IDF board, a triple naming another chip — seeded first so the vocabulary checks below
    // add to them rather than replace them.
    let mut refusals: Vec<String> = Platform::validate_doc(&doc);
    for key in ["capabilities", "realized"] {
        if let Some(block) = doc.get(key) {
            // Two halves of one discipline: the *name* has to be in the vocabulary, and the *value*
            // has to have the structure the vocabulary gives that name.
            refusals.extend(
                unknown_names(block)
                    .into_iter()
                    .chain(malformed_capabilities(block))
                    .map(|r| format!("{key}: {r}")),
            );
        }
    }
    if let Some(devices) = doc.get("devices") {
        refusals.extend(
            unknown_device_roles(devices)
                .into_iter()
                .map(|r| format!("devices: {r}")),
        );
    }
    refusals.sort();
    refusals.dedup();

    // A chip is a fixed set of core fields: whatever the document leaves out is named, so a
    // capture fills it rather than writing a chip with no `architecture` and no refusal.
    let missing = if kind == "chip" {
        missing_chip_fields(&doc)
    } else {
        Vec::new()
    };

    // Facts whose origin is stated and still to be confirmed — **reported, never refused**: an
    // unconfirmed fact is an honest state, and refusing it would push a capture towards inventing a
    // confirmation. A confirmed fact with no source is the opposite and *is* refused, by the
    // loader's own rule (`Platform::validate_doc` → `provenance_refusals`), which reaches `refusals`
    // above. Nothing to list for a document that does not parse.
    let unconfirmed = parsed
        .as_ref()
        .map(|platform| platform.unconfirmed_facts())
        .unwrap_or_default();

    let preview = seeder_input(&blocks_of(&doc));
    let refused = !refusals.is_empty();
    let ok = schema_error.is_none() && !refused && missing.is_empty();

    let mut result = json!({
        "ok": ok,
        "kind": kind,
        "id": doc.get("id"),
        "name": doc.get("name"),
        "parse_error": Value::Null,
        "schema_error": schema_error,
        "missing": missing,
        "refusals": refusals,
        "unconfirmed": unconfirmed,
        "preview": preview,
    });
    // A refusal is only useful if the next attempt can succeed: echo the vocabulary the names and
    // structures are checked against, in the same envelope as `capabilities/vocabulary`, so the model
    // corrects the spelling or the structure from the answer instead of guessing again.
    if refused {
        result["vocabulary"] = vocabulary_reply();
    }
    result
}

/// The capability catalogue envelope — `{ categories: [{ category, capabilities }] }` — identical to
/// the `capabilities/vocabulary` RPC.
///
/// Shared so a refusal's echo and the picker's catalogue are one reply: a model handed a refusal
/// reads exactly what the UI's picker would offer, and cannot be told a name the validator refuses.
pub fn vocabulary_reply() -> Value {
    let categories: Vec<Value> = crate::capability_vocabulary::categorized_paths()
        .into_iter()
        .map(|(category, capabilities)| {
            json!({ "category": category, "capabilities": capabilities })
        })
        .collect();
    json!({ "categories": categories })
}

/// The entry's kind. `chip:` is the discriminator [`Platform::kind`] uses; the board-only blocks are
/// the fallback for a board that has not named its silicon yet (which validation reports anyway).
fn entry_kind(doc: &Value, hint: Option<&str>) -> &'static str {
    match hint {
        Some("board") => "board",
        Some("chip") => "chip",
        _ if doc.get("chip").is_some()
            || ["realized", "devices", "pins", "companions"]
                .iter()
                .any(|key| doc.get(*key).is_some()) =>
        {
            "board"
        }
        _ => "chip",
    }
}

/// The capability blocks of a parsed document, in the structure [`seeder_input`] consumes.
fn blocks_of(doc: &Value) -> Value {
    let mut out = serde_json::Map::new();
    for key in CAPABILITY_BLOCKS {
        if let Some(block) = doc.get(key) {
            out.insert(key.to_string(), block.clone());
        }
    }
    Value::Object(out)
}

// ============================================================================
// write
// ============================================================================

/// Write a validated entry into the catalogue: **the graph is the record**, and the write is the
/// whole of it — no file is written.
///
/// The entry is published ([`crate::platform_write::publish`] — node, capability/pin/device edges,
/// a catalogue version); nothing else happens. There is no catalogue file to keep in step: a file
/// written from here would be a second copy that can disagree, and a copy that disagrees with the
/// record is worse than no copy.
///
/// The entry published is the **parsed** one, not the text: what reaches the graph is the same
/// document [`validate_text`] accepted, capability blocks included. An `image:` is carried as the
/// entry states it — a bare local name names no file the graph could draw, so a picture is attached
/// through `platform/set_image`, which copies the file and publishes its absolute path.
async fn write(graph: &mpsc::Sender<MemoryGraphMessage>, args: &Value) -> Result<Value, String> {
    let kind = arg_str(args, "kind").ok_or("platform/write: 'kind' is required (board|chip)")?;
    if kind != "board" && kind != "chip" {
        return Err(format!(
            "platform/write: 'kind' must be 'board' or 'chip', not '{kind}'"
        ));
    }
    let content =
        arg_str(args, "content").ok_or("platform/write: 'content' (the YAML) is required")?;
    let overwrite = args
        .get("overwrite")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    // An entry the catalogue would refuse must never reach the graph: validate with the same rules,
    // then write only what passed. The diagnostic is returned either way, so a refusal is a fact
    // the model can act on rather than an error string it has to parse.
    let validation = validate_text(Some(&kind), &content);
    if validation["ok"] != json!(true) {
        return Ok(json!({
            "ok": false,
            "written": false,
            "validation": validation,
        }));
    }

    let declared_id = validation["id"]
        .as_str()
        .ok_or_else(|| "platform/write: the YAML has no string `id:`".to_string())?;
    let id = match arg_str(args, "id") {
        Some(id) if id != declared_id => {
            return Ok(json!({
                "ok": false,
                "written": false,
                "error": format!("`id` ({id}) does not match the YAML's `id:` ({declared_id})"),
                "validation": validation,
            }));
        }
        Some(id) => id,
        None => declared_id.to_string(),
    };

    // The parse lifts the capability blocks (`realized:`, `pins:`, …) off the top level onto the
    // model, which is what the graph write carries.
    let entry = Platform::parse_catalogue_yaml(&content).map_err(|e| {
        format!("platform/write: the YAML that validated does not parse into an entry: {e}")
    })?;
    if entry.id != id {
        return Ok(json!({
            "ok": false,
            "written": false,
            "error": format!("the YAML's `id:` ({}) does not match `{id}`", entry.id),
            "validation": validation,
        }));
    }

    let id = bare_id(&id)?;

    // What the catalogue already holds is the **graph**. `overwrite` is the only way past it: a
    // second capture of the same id is a correction, not an accidental duplicate.
    let held = crate::platform_catalogue::resolve(graph, &id).await?;
    if held.is_some() && !overwrite {
        return Ok(json!({
            "ok": false,
            "written": false,
            "error": "already exists; pass `overwrite: true` to replace it",
            "validation": validation,
        }));
    }

    crate::platform_write::publish(graph, &entry).await?;

    Ok(json!({
        "ok": true,
        "written": true,
        "graph": true,
        "validation": validation,
    }))
}

/// `id` as the graph node name: a bare stem, no separator and no `..`.
///
/// The id is what a `via` edge and a `platforms/config` key name, so a value that could read as a
/// path somewhere else is refused here rather than stored and discovered later.
fn bare_id(id: &str) -> Result<String, String> {
    let id = id.trim();
    if id.is_empty() {
        return Err("platform/write: `id` must not be empty".to_string());
    }
    if id.contains('/') || id.contains('\\') || id.contains("..") {
        return Err(format!(
            "platform/write: `id` '{id}' must be a bare stem (no separators or '..')"
        ));
    }
    if !id
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err(format!(
            "platform/write: `id` '{id}' may contain only letters, digits, '-', '_' and '.'"
        ));
    }
    Ok(id.to_string())
}

// ============================================================================
// set image
// ============================================================================

/// Attach a picture to a board: copy the chosen image into the board store and publish the entry
/// with `image:` set, so `platforms/config` carries the resolved absolute path and the
/// configuration screen can draw the picture without a restart.
///
/// **The board is read from the graph**, which is the record, and the entry goes back there with
/// `image:` set on it ([`crate::platform_write::publish`]: node, edges, a catalogue version). The
/// picture is the one file this writes — it is the asset the screen draws — and no catalogue YAML
/// is re-rendered: the graph entry is the record, and the file beside it is not kept in step.
/// Nothing is edited line by line any more — a line edit made the file the master of a fact the
/// graph is supposed to own, and the comment it was protecting is what the structured
/// `provenance:` map now carries.
pub async fn set_board_image(
    graph: &mpsc::Sender<MemoryGraphMessage>,
    args: &Value,
) -> Result<Value, String> {
    let board = arg_str(args, "board").ok_or("platform/set_image: 'board' is required")?;
    let image_path =
        arg_str(args, "image_path").ok_or("platform/set_image: 'image_path' is required")?;

    let dir = Platform::default_board_dir();
    // The entry **as the graph holds it**: a resolved board (`platform_catalogue::resolve`) would
    // carry its chip's build facts, and publishing those back would stamp them on the board.
    let catalogue = crate::platform_catalogue::load_catalogue(graph).await?;
    let Some(mut platform) = crate::platform_catalogue::entry_in(&catalogue, &board) else {
        return Ok(json!({
            "ok": false,
            "error": format!(
                "no board '{board}' in the catalogue — capture the board before adding its picture"
            ),
        }));
    };
    let src = PathBuf::from(&image_path);
    if !src.is_file() {
        return Ok(json!({
            "ok": false,
            "error": format!("no file at {image_path}"),
        }));
    }

    let dest = attach_image(&dir, &src)?;
    platform.image = Some(dest.to_string_lossy().into_owned());
    crate::platform_write::publish(graph, &platform).await?;

    Ok(json!({
        "ok": true,
        "image": dest.display().to_string(),
    }))
}

/// Copy `src` beside the board store as `dir/<bare image name>`.
///
/// Split from [`set_board_image`] so the filesystem half — confinement and the copy — is testable
/// without a graph actor.
fn attach_image(dir: &Path, src: &Path) -> Result<PathBuf, String> {
    let name = src.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let filename = safe_image_filename(name)?;
    let dest = dir.join(&filename);
    // `safe_image_filename` admits no separator, so the join cannot escape `dir`; assert it anyway.
    if dest.parent() != Some(dir) {
        return Err(format!(
            "platform/set_image: refusing to write outside {}",
            dir.display()
        ));
    }
    // Re-adding the file that already sits beside the board is a no-op copy, not an error — and a
    // `copy` from a path onto itself would truncate the source.
    if src != dest.as_path() {
        std::fs::copy(src, &dest).map_err(|e| {
            format!(
                "platform/set_image: cannot copy {} to {}: {e}",
                src.display(),
                dest.display()
            )
        })?;
    }
    Ok(dest)
}

/// An image file name confined to the board store, with an extension the UI can draw.
fn safe_image_filename(name: &str) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() || name.contains('/') || name.contains('\\') || name.contains("..") {
        return Err(format!(
            "platform/set_image: '{name}' must be a bare file name"
        ));
    }
    let ext = Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase());
    let is_image = matches!(
        ext.as_deref(),
        Some("png" | "jpg" | "jpeg" | "gif" | "webp" | "heic" | "tif" | "tiff" | "bmp")
    );
    if !is_image {
        return Err(format!(
            "platform/set_image: '{name}' is not an image (png, jpg, jpeg, gif, webp, heic, tif, bmp)"
        ));
    }
    Ok(name.to_string())
}

fn arg_str(args: &Value, key: &str) -> Option<String> {
    args.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string)
}

// ============================================================================
// The prompt discipline
// ============================================================================

/// The **prose** half of the guidance appended to the chat system prompt when the matched intent is
/// `board/capture`. [`board_capture_guidance`] puts the capability vocabulary beneath it, so the
/// names and structures this prose refers to are in the prompt rather than a guess.
///
/// The failure mode this exists for is **invented pins**: a plausible-looking GPIO table is worse
/// than an absent one, because it builds and then does not work. Every rule here is a way to make
/// the model stop at what a source actually says.
pub const BOARD_CAPTURE_PROSE: &str = r#"## Board capture

You are capturing a **board** (and, when needed, the silicon it runs on) into Spire's catalogue.
The result is not documentation: an application design resolves against this board's `id`, so a
wrong pin or an unknown capability becomes a wrong build.

### Ask for the target first

If the user has not named the board — the **Add board…** action sends only "capture a board" — ask
which board they want captured (and, if they know it, the chip), then wait. Do not guess a board,
and do not search the local project for board files: this repository is not a catalogue of
candidates, and the vendor's documentation is the source. Research starts once a board is named.

### Research first, in this order

1. The vendor's product/docs page — the pinout table and the part list.
2. The vendor's wiki or the board's BSP on GitHub — what the BSP actually configures.
3. The schematic PDF — the only authority for a net label. Use `process_spawn`/`terminal_execute`
   (`pdftotext`, or a small script) when `search/web_extract` cannot read it.
4. The ESP Component Registry (`registry/search`, `registry/component`) — the BSP's managed-component
   name and whether a driver already exists.

A fact stated by **one** source is a candidate, not a fact. A pin stated by two independent sources
(datasheet + BSP, or schematic + BSP) is a fact. When a pin is only readable from a schematic you
could not fully extract, write it with the source you could not confirm it against and
`confirmed: false`.

### Spend rounds on work, not on repetition

A round may carry **several** tool calls — the runner executes every call in it before the next
model turn — so batch them. One round can ask the vendor page, the wiki and the registry together;
another can validate the chip and the board. A capture has a bounded number of rounds, and spending
one per call is how a correct capture runs out of steps before it writes either entry.

Do not re-run a call that already gave its answer: a second identical `platform/validate` on a
document that returned `ok` spends a round and changes nothing. Validate once, write, then move on to
the reload.

### Write in this order

The catalogue is the **graph**, not a directory: `platform/write` publishes the entry and writes no
file, so there is nothing on disk to check it against. Read an entry back with `platforms/reload`
below, never by looking for a file.

1. If the silicon is new, write the **chip** first (`kind: "chip"`): `id`, `name`, `os: esp-idf`,
   `family`, `architecture` (`cpu_family`, `cpu`, `endian`, `target_triple`), `library_hints`, and
   `capabilities:` — only what the **silicon** can do, and all of them required (a chip's core set
   is fixed; `platform/validate` names any absent field in `missing`). Do not put board facts here.
2. Then write the **board** (`kind: "board"`): `id` (kebab-case), `name`, `os: esp-idf`, `chip`,
   and, when the vendor publishes one, `bsp` in its **namespaced** form (`espressif/m5stack_core_s3`).
   Optionally `image`, then `realized`, `devices`, `pins`, `companions`, `library_hints`.

The split is strict: **chip facts on the chip, measured facts on the board.** A triple or a radio
belongs to the silicon; a GPIO, a strap, a part address and a bus belong to the board. A chip owns
its own build facts, so it may also state `toolchain`, `sysroot` and `device`; what it may never
carry is a board's blocks — `chip`, `bsp`, `image`, `realized`, `devices`, `pins`, `companions`.

- `realized:` — what the board provides, **nested by category**: `io: { usb: { role: device } }`
  (the category is the outer key; the one dotted key `io.usb: { ... }` is refused). A capability
  realized through a companion names it (`via: esp32c5`).
- `devices:` — the parts the board carries: `name: { roles: [<capability path>], part, bus, address }`.
  A part's name is what an application's `resources:` refers to, so name it as the design would.
- `pins:` — the wiring a driver needs, as a **bus vocabulary**: `led`, `button_boot`, `i2c_internal`,
  `sd`, `grove: { a: { i2c: [SDA, SCL] } }`. A Grove port written as a tree is addressed `grove.a`.
- `companions:` — silicon the board carries for a capability its host chip lacks.
- `library_hints:` — one **record per statement** the implementation prompt reads: bus sharing,
  strapping pins, API traps. Each carries where it came from (`text`, `source`, `confirmed`); the
  honesty rules below give the form.

### Honesty rules — these are not optional

- **Absence is omission.** If a source does not state a pin, do not write one. An absent pin is
  honest; an invented pin is a build that lies.
- Never restate a chip fact on the board, and never copy a pin table "for completeness".
- Never widen an `enum` value to something the vocabulary does not list — a refusal from
  `platform/validate` is the answer, not a reason to rename the capability.
- A capability or device role you cannot find in the vocabulary is a **typo** until proven
  otherwise. Use `platform/validate` and fix the spelling; do not invent a new name. A part whose
  capability nobody has named yet (a BMP280's `sensing.pressure`) is `capabilities/add` — one
  additive call that names it with its structure — and never a rename to a name that happens to
  exist.
- **Every fact you state carries its origin.** A fact is `{ source: <url | document>, confirmed:
  true }` when you read it in a source, and `{ source: <where to confirm it>, confirmed: false }`
  when you saw it once and could not confirm it. `platform/validate` **refuses** a fact marked
  `confirmed` with no `source`, so a confirmation always names what it was confirmed from, and it
  lists the unconfirmed ones in `unconfirmed` so the person sees which are still open. A fact with
  neither is an unsourced assertion — leave it out rather than assert it.
- `library_hints:` is one `- text: …` record per hint, with `source:` and `confirmed:` on the same
  record — never a `# Source:` comment (the parse drops a comment and no node can hold one) and
  never a provenance key under `library_hints.` (refused):

  ```yaml
  library_hints:
    - text: "The Grove port shares I2C with the internal bus"
      source: https://docs.m5stack.com/core-s3/pinout
      confirmed: true
    - text: "GPIO0 is a strapping pin and must be low at boot"
      source: schematic p.2
      confirmed: false
  ```
- The same shape records the origin of a **pin, device or realization fact**, keyed by its dotted
  path into the entry (`pins.i2c.sda`, `devices.pmic.address`, `realized.media.camera`):

  ```yaml
  provenance:
    pins.i2c.sda:
      source: https://example.com/schematic.pdf
      confirmed: true
  ```

### The loop

1. `platform/validate { yaml: <chip YAML>, kind: "chip" }` → fix `missing`/`refusals`/`schema_error` until `ok`.
2. `platform/write { kind: "chip", content: <chip YAML> }` → the chip is in the catalogue once the
   write reported `written: true`: the graph is the catalogue, and the write writes nothing else.
3. `platform/validate { yaml: <board YAML>, kind: "board" }` → fix until `ok`.
4. `platform/write { kind: "board", content: <board YAML> }`.
5. `platforms/reload { board: "<id>" }` → read `profile`: every capability the board declares must
   be there, and `via` must be the right chip for each one. This is your read-back, not a second
   write — the write has already landed, and the profile is read from the graph the write went to.
6. If the profile is wrong, fix the YAML with `overwrite: true` and repeat from 5.

Do not report success until `platform/write` returned `written: true` and the profile shows the
capabilities and `via` chips you intended. If a value is unverified, say which one and why.
"#;

/// The **prose** half of the guidance appended to the chat system prompt when the matched intent is
/// `chip/capture`. [`chip_capture_guidance`] puts the capability vocabulary beneath it.
///
/// A chip capture is the narrower half of a board capture: it writes **only** a chip
/// (`kind: "chip"`) and never a board. The workflow is otherwise the same discipline — ask,
/// research, validate, write, reload — because the failure mode is the same: an invented triple or
/// capability is a build that lies about the silicon.
pub const CHIP_CAPTURE_PROSE: &str = r#"## Chip capture

You are capturing a **chip** — the silicon a board is built around — into Spire's catalogue. The
result is not documentation: every board names its chip, and an application's build resolves against
this chip's architecture, so a wrong triple or an invented capability becomes a build that fails, or
one that claims hardware the silicon does not have.

### Ask for the target first

If the user has not named the chip — the **Add chip…** action sends only "capture a chip" — ask
which chip they want captured, then wait. Do not guess a chip, and do not search the local project for
chip files: this repository is not a catalogue of candidates, and the vendor's documentation is the
source. Research starts once a chip is named.

### Research first, in this order

1. The vendor's product page and datasheet — the part number, the cores, the radios, the memory.
2. The vendor's technical reference manual (TRM) — the architecture and the peripheral set.
3. The toolchain / SDK docs (for Espressif, the ESP-IDF target table) — the exact `target_triple`
   and CPU name the build uses.
4. The ESP Component Registry (`registry/search`, `registry/component`) — a driver or HAL that
   already exists.

A fact stated by **one** source is a candidate, not a fact. A triple or a CPU name stated by two
independent sources (SDK docs + datasheet) is a fact.

### Write one entry — a chip

The catalogue is the **graph**, not a directory: `platform/write` publishes the entry and writes no
file, so there is nothing on disk to look for.

The chip holds only what belongs to the **silicon**, and states the **same core fields every
time** — the set is fixed, and `platform/validate` names whichever is absent in `missing` rather
than writing a chip that quietly omitted one:

- `id` (kebab-case), `name`, `os: esp-idf`, `family` — the family name the variant belongs to
  (`esp32`), not the chip's own id (`esp32s3`).
- `architecture:` — `cpu_family` (`xtensa` or `riscv`), `cpu` (the `IDF_TARGET` the build is
  invoked for), `endian` (`little` or `big`), and the `target_triple` the compiler is invoked with
  — either spelling of *this chip's* triple: the vendor gcc's (`xtensa-esp32s3-elf`, or the
  family-wide `riscv32-esp-elf`) or rustc's (`xtensa-esp32s3-espidf`, `riscv32imc-esp-espidf`). A
  triple copied from another chip is refused by name.
- `capabilities:` — what the silicon can do, **nested by category**: `radio: { wifi: { ... },
  bluetooth: { ... } }`, `sensing: { ... }`, and so on (never the one dotted key
  `radio.wifi: { ... }`). Never a board's display or a GPIO here.
- `library_hints:` — one **record per statement** about the silicon, each carrying where it came
  from (`text`, `source`, `confirmed`); the honesty rules below give the form.

**Do not write a board.** This is a chip capture: no `pins`, no `devices`, no `companions`, no
`realized` — those are board facts. If the user also wants a board captured, that is the **Add
board…** flow, not this one.

### Honesty rules — these are not optional

- **Absence is omission.** If a source does not state a capability, do not write one.
- Never widen an `enum` value to something the vocabulary does not list — a refusal from
  `platform/validate` is the answer, not a reason to rename the capability.
- A capability you cannot find in the vocabulary is a **typo** until proven otherwise. Use
  `platform/validate` and fix the spelling; do not invent a new name. A capability nobody has named
  yet is `capabilities/add` — one additive call that names it with its structure — and never a
  rename to a name that happens to exist.
- **Every fact you state carries its origin.** A fact is `{ source: <url | document>, confirmed:
  true }` when you read it in a source, and `{ source: <where to confirm it>, confirmed: false }`
  when you saw it once and could not confirm it. `platform/validate` **refuses** a fact marked
  `confirmed` with no `source`, so a confirmation always names what it was confirmed from, and it
  lists the unconfirmed ones in `unconfirmed` so the person sees which are still open. A fact with
  neither is an unsourced assertion — leave it out rather than assert it.
- A `library_hints:` hint is one `- text: …` record each, with `source:` and `confirmed:` on the
  same record — never a `# Source:` comment (a comment is dropped by the parse and lives in no
  node) and never a provenance key under `library_hints.` (refused):

  ```yaml
  library_hints:
    - text: "RV32IMAC only; there is no std-vs-no_std choice on this family"
      source: https://docs.espressif.com/esp32c6/architecture
      confirmed: true
    - text: "Wi-Fi 6 support depends on the ESP-IDF version"
      source: ESP-IDF v5.x release notes
      confirmed: false
  ```
- The same shape records the origin of a **capability or device fact**, keyed by its dotted path
  into the entry (`pins.i2c.sda`, `devices.pmic.address`, `realized.media.camera`):

  ```yaml
  provenance:
    pins.i2c.sda:
      source: https://example.com/schematic.pdf
      confirmed: true
  ```

### The loop

1. `platform/validate { yaml: <chip YAML>, kind: "chip" }` → fix `missing`/`refusals`/`schema_error` until `ok`.
2. `platform/write { kind: "chip", content: <chip YAML> }`.

The chip is in the catalogue once the write reported `written: true` — the graph is the catalogue, so
no reload is needed. `platforms/reload` reads the catalogue back out of the graph and is not part of a
chip capture.

Do not report success until `platform/write` returned `written: true`. If a value is unverified, say
which one and why.
"#;

/// The capability vocabulary a capture must write in — every path with its structure, grouped by
/// category and generated from the embedded vocabulary so the prompt and the validator cannot drift.
///
/// The model is handed the names *and* their structures because the failure this exists for is a guess:
/// a capture that invents `connectivity.wifi` or structures `io.usb` as `{ device: true }` spends rounds
/// on refusals one table would have prevented.
fn capability_vocabulary_section() -> String {
    use std::fmt::Write as _;

    let mut out = String::from(
        "### The capability vocabulary\n\n\
         These paths are what `capabilities:` and `realized:` may name. In both, a capability is\n\
         **nested by category**: the category is the outer key, the capability the key beneath it,\n\
         and its properties under that — `radio: { wifi: { standard: \"802.11ax\" } }`.\n\
         Never write the path as one dotted key (`radio.wifi: { ... }`): `radio.wifi` is not a\n\
         category, so `platform/validate` refuses it as an unknown category. A device's `roles:`\n\
         is the exception — it takes the dotted path as a **string** (`roles: [\"media.display\"]`).\n\n\
         A property is optional (absence is omission); a property you *do* state must match the\n\
         structure beside it, and a property the structure does not list is refused. `via:` (a chip id)\n\
         and `firmware:` may be added to any capability.\n\n",
    );
    let mut category = String::new();
    for (path, structure) in crate::capability_vocabulary::capability_catalog() {
        let group = path.split('.').next().unwrap_or(&path);
        if group != category.as_str() {
            if !category.is_empty() {
                out.push('\n');
            }
            let _ = writeln!(out, "- **{group}**");
            category = group.to_string();
        }
        let _ = writeln!(out, "  - `{path}` {structure}");
    }
    out
}

/// The board-capture guidance: the prose discipline plus the capability vocabulary beneath it.
pub fn board_capture_guidance() -> String {
    format!(
        "{}\n\n{}",
        BOARD_CAPTURE_PROSE,
        capability_vocabulary_section()
    )
}

/// The chip-capture guidance: the prose discipline plus the capability vocabulary beneath it.
pub fn chip_capture_guidance() -> String {
    format!(
        "{}\n\n{}",
        CHIP_CAPTURE_PROSE,
        capability_vocabulary_section()
    )
}

/// The guidance appended to the chat system prompt when the matched intent is `application/create`.
///
/// An application is its **composition** — the board, the resources, the units, the messages and the
/// wiring a tree is built from — and this flow's product is that file, not a paragraph about it. The
/// failure mode it exists for is a *sketch*: a model that describes an architecture well and leaves
/// the person to draw it. The two doors it names turn words into a **validated** `composition.spire`,
/// and each is a real check rather than a suggestion.
pub const APPLICATION_CREATE_GUIDANCE: &str = r#"## Application creation

You are creating an **application** — its `composition.spire`: the board, the resources, the units,
the messages and the wiring an ESP-IDF tree is built from. The product of this flow is a **validated
composition**, not a description of one. Do not hand the person an architecture to draw; compose it.

### Ask for the target first

If the user has not said what the application should do — the **New application…** action sends only
"create an application" — ask what it should do, in their own words, and wait. A sentence or two is
enough ("a PM2.5 meter with a touch screen, logging to an SD card"). Do not guess an application, and
do not browse the local repository for candidates: this flow starts from what the person wants.

You also need the **board** it is built for. If they have not named it, ask which board (or read it
from the project's board step) and wait. A composition is resolved against its board, and a board
nobody named is one whose buses, addresses and pins would be invented.

### The two doors, in this order

1. **`createProject/BriefApplication { description }`** → `{ brief }`. The brief is the application
   read into capabilities, suggested units and the six points (`purpose`, `senses`, `acts_on`,
   `reacts_to`, `timing`, `missing`). Its `decided` cells are the reading the design carries, so read
   the brief back in a sentence or two — the summary, the capabilities, and anything you decided for
   the person — and let them correct it before you compose. Its `contracts` are the message structures it
   decided; pass them on verbatim and do not restate them.

2. **`createProject/ComposeApplication { brief, board, name }`** → `{ spec, composition, marker,
   wiring }`. This is the composition: `spec` is the design, `composition` is the YAML a person
   opens, `marker` is the framework line the scaffold writes, and `wiring` is the board's own pins for
   each resource. It is checked before it comes back — the structural rules *and* the board's facts —
   so a `spec` here is one a tree can be built from, not a draft.

   Pass the `brief` object from step 1 **verbatim**, and the `board` as the person named it:
   `{ "board": "<catalogue id>", "chip": "<chip>", "bsp": "<bsp>" }`. When a library root is in play,
   pass it as `libraryRoot`, so `source: existing` is checked against the components that exist.

   **When the person is redesigning a project that already exists on disk**, pass its root as
   `rootDir`. The door then writes `composition.spire` there and answers `file: { path, written,
   note }`: `written: true` means the tree now states this design, and a `note` with `written: false`
   means the file holds edits of its own and was left alone — say so, and name the file to edit rather
   than editing it yourself. Do not pass a `rootDir` for a project that does not exist yet: there is
   nothing to write into, and the scaffold writes the file when it creates the tree.

### Then report the composition, and stop

Say what the composition contains — the framework, the resources, the units and the edges — and that
the file is `composition.spire`. A person who wants the tree created, filled and built says so next;
those are `createProject/Scaffold`, `createProject/Fill`, `createProject/VerifyApplication` and
`createProject/BuildComposition`, and they are a **separate, explicit** request. Do not scaffold a
tree the person has not asked for.

### The honesty rules

- **The board is a fact, not a guess.** Copy its id, chip and BSP from the person or the project;
  never invent a board, a bus, a pin or an address — the composition is resolved against the board's
  own wiring, and a guessed one is refused.
- **The brief is the design's memory.** Carry its `decided` cells into the composition; do not
  re-decide a point the person has already seen and accepted. Its `contracts` — the message structures it
  decided — are carried for you: `ComposeApplication` puts them into `messages:` before the design is
  checked, so pass the brief **verbatim** and do not retype a structure it already states.
- **The composition is the application.** Do not add a device, a unit or an edge the brief did not ask
  for. A superset is not a richer design; it is a different one.
- **The on-chip radio is a capability, not a part.** `radio.wifi` and `radio.bluetooth` come from the
  silicon; a design reaches them through a `library` component (the library's `ble` provides
  `radio.bluetooth`), named once as a unit — never as a `driver` on a `bus`, and never with a
  `resources` entry or a `bus` of its own.
- When a door returns `error`, report it in the check's own words and fix what it names — the errors
  are written to be repaired from.

Do not report success until `createProject/ComposeApplication` returned a `spec`. A brief is not an
application.
"#;

/// The tools an `application/create` turn is allowed to use: the two doors that produce the brief and
/// the composition, the tree doors for the person who asks for one, and the research a design may
/// need.
///
/// It is its own surface rather than a third capture: an application turn writes a *composition*,
/// which is neither a platform entry (`platform/write`) nor a library component
/// (`idf_add_component`). Offering those here is how one flow ends up writing another flow's
/// artifact.
pub const APPLICATION_CREATE_TOOLS: &[&str] = &[
    // The flow itself: a brief, then a composition.
    "createProject/BriefApplication",
    "createProject/ComposeApplication",
    // The person's next request may be the tree. The doors are here so "and scaffold it" is the
    // same flow rather than a dead end.
    "createProject/Scaffold",
    "createProject/Fill",
    "createProject/VerifyApplication",
    "createProject/FinalizeManifest",
    "createProject/BuildComposition",
    // Research what a part is, and whether a driver already exists.
    "rag/search",
    "search/web",
    "search/web_extract",
    "registry/search",
    "registry/component",
];

/// The guidance appended to the chat system prompt when the matched intent is `component/create`.
///
/// A component is a **library** artifact, not a project: the add writes a skeleton and a
/// `ComponentSpec`, and the fill writes the code the host test gates. The workflow mirrors a
/// capture — ask, research, decide the kind, add, report — because the failure mode is the same: a
/// component whose kind, device or roles are guessed is a contract that lies, and the kind is not
/// recoverable after the skeleton is written.
pub const COMPONENT_CREATE_GUIDANCE: &str = r#"## Component creation

You are creating a **component** in Spire's vendored ESP-IDF component library. The result is not a
note about a part: the component's `CMakeLists.txt` states its kind, its spec records the device it
drives and the roles it provides, and every later edit starts from that spec — so a guessed kind,
part or role is a contract that lies, and the kind cannot be changed once the skeleton is written.

### Ask for the component first

If the user has not said what to build — the **Add component…** action sends only "create a
component", and "add a driver" names the kind but not the part — ask for it, then wait. A kind is
one answer; the part (for a driver) or what the code computes (for a library) is the other. Do not
guess, and do not browse the local repository for a candidate: the component is described by the
user and its device by the datasheet, not by a file that happens to be nearby. Research starts once
the component is named.

### Decide the kind, and say why

Two kinds exist, and the choice decides the whole skeleton:

- **driver** — one device on **one bus** (`i2c`, `spi`, `uart`). It gets a bus seam, a fake bus and
  a host-test harness. Name the part, the bus and (when the bus addresses it) the address.
- **library** — pure code: an algorithm, a filter, a codec, a parser. It gets a plain unit test, and
  **no device, no bus and no board**.

If the user's words leave the kind unclear (a "sensor" is a driver; "averaging" is a library), ask
one question and wait rather than guess. A bus passed for a library is a contract that lies.

### "Add a library" may name one the project should use

The words that open this flow include "add a driver" and "add a library", because that is how people
ask for a component. But a library can also be one the **project should use** — a dependency declared
in its `main/idf_component.yml` — and that is a different job: this flow writes into the component
library, which is no project's tree and has no application to depend on anything. If what the user
describes is a dependency (a published component, a version, a `REQUIRES` line), say so plainly and
stop, rather than authoring a stub for code that already exists elsewhere. `registry/search` and
`registry/component` will tell you whether the component they mean is published — and if it is, the
sentence to say is that the project can depend on it, not that a copy was written.

### Research before writing — a driver's facts come from its part

1. The `device-facts` corpus first (`rag/search`, domain `device-facts`) — the part's own document
   is the authoritative key. If the corpus has no document for this part, say so and use the
   vendor's datasheet.
2. The vendor's datasheet and product page (`search/web`, `search/web_extract`) — registers,
   command framing, word order, checksums, the bus address.
3. The ESP Component Registry (`registry/search`, `registry/component`) — whether a driver already
   exists that should be used instead of written.

A fact stated by **one** source is a candidate, not a fact. A register, an address or a framing rule
stated by two independent sources is a fact. Never invent a register, an address or a command byte:
an absent fact is honest, an invented one is a component that breaks the device it talks to.

### Honesty rules — these are not optional

- **Absence is omission.** If a source does not state a register, an address or a role, do not write
  one.
- A role is a capability path the shared vocabulary knows (`sensing.temperature`). Use the exact
  path; a path you cannot find in the vocabulary is a **typo** until proven otherwise — never invent
  a new one. `idf_add_component` refuses a role the vocabulary does not know.
- A driver's device is a **part and a bus**; without both, leave `device` unstated rather than
  naming half of one.
- Do not widen a kind: a driver is not a library written with a bus, and a library is not a driver
  without one.
- Cite the source in the `description` prose (`from the SHT20 datasheet, §4.2`) when a fact is not
  obvious.

### A component that is already in the library is not added again

The library already holds components — its framework, and the drivers and libraries it has grown — so
the name the user gives may be one of them. `idf_add_component` refuses to write over one: the files
are written, not merged, so an add would replace a working component with an empty stub. The refusal
is the answer, not an obstacle. Say the component is already in the library, and offer to fill or
extend it with `idf_component_edit`. Do not rename the same part to get around it — a copy under a
second name is a component nothing else can find.

### Write in this order

1. Call `idf_add_component` with:
   - `name` — the component's directory, namespace and class;
   - `kind` — `driver` or `library`, as decided above;
   - `bus` — required for a driver, meaningless for a library;
   - `part`, `address` — a driver's device, when the part has an address;
   - `roles` — only paths from the vocabulary;
   - `description` — the **fill prose**: what the component should become, and the facts it must be
     written from. Every later edit starts from this sentence.

   Omit `root`: the tool writes to the component library.
2. Read the result. `files` names the skeleton it wrote, and `fill` names what is still the model's
   job. A skeleton is **not** the working component — do not call it finished.
3. If the user asked for the code as well, call `idf_component_edit` with the same `name` and the
   instruction that describes the protocol or the algorithm. The edit is kept only if the
   component's host test compiles and passes; a refused edit is rolled back byte-for-byte.

Do not report success until `idf_add_component` returned its `files`. If a value is unverified, say
which one and why — and never claim a driver works because its skeleton exists.
"#;

/// The guidance appended to the chat system prompt while the component flow is **filling**: the
/// stage that begins when `idf_add_component` returns its files.
///
/// The create guidance ends by telling the model to ask whether the code is wanted as well, which is
/// exactly the question whose answer ("yes please", "now write it") names no component, no kind and
/// no intent. By the time those words arrive, the only place the component exists is the flow's
/// state — so this section's first line is written by [`component_fill_guidance`], naming the
/// component the add reported, and the rules below are what make a fill land rather than be claimed.
pub const COMPONENT_FILL_GUIDANCE: &str = r#"### A skeleton is not the component

`idf_add_component` wrote a template: a header with the structure, a source that returns nothing, and a
host test that pins that nothing. Nothing in it computes anything yet. Do not describe it as
working, and do not answer "done" for a turn that only added it — the fill is the work, and the
component is what exists when its host test proves it.

### Fill it with `idf_component_edit`

One call, with:

- `name` — the component named above, exactly;
- `instruction` — the component restated as a whole: what it computes or the protocol it speaks, its
  inputs and outputs, and the cases where it refuses. On success this becomes the spec's
  `description`, which is what every later fill starts from, so a sentence about only this turn's
  delta narrows the contract permanently.
- `root` — omit it. The component is in the library named above; the edit resolves the same library
  the add wrote into.

The edit's scope is the component's **code**: the header, the source and the test. The manifest, the
bus seam and the fake bus belong to the tool — a hand-written seam is a seam nothing checks.

### A wrong contract is revised, not bent

`idf_component_edit` writes the code only; the invariants, the roles and the device are the contract
the add stated, and the edit reads them, it does not change them. If the code the component needs
cannot hold an invariant — or a role or a device is simply wrong — do not call `idf_component_edit`
again hoping it will change the contract. Fix the contract with `idf_component_spec` (the same
`name`, only the wrong fields), then fill the code against the corrected contract. The `description`
a kept edit already rewrites, so `idf_component_spec` is for what an edit cannot reach.

### The host test is the gate, and it is not negotiable

A round is kept only if those files compile and the component's own host test passes. A refused
round is rolled back **byte for byte**, so a refusal means *nothing changed*: read `build_output` (the
compiler's own words) or `test_output` (the failing case and what it expected), fix the code, and
call again with the same `name`. Never report a fill that was refused as done, and never narrow the
test to make it pass — the test is what the component will be trusted on.

### Report the verdict in the tool's words

`verified`, `files_changed`, `files_reverted`, `caveats` say what happened; "it works" does not.
`verified: HostOnly` means the code was proved against the host test and **not** against the part, so
say what the test does not cover — a driver's protocol is checked against the fake bus, not the
device it will talk to.

### Cost and scope

A fill of an existing component needs no research: its spec records the facts the add was given, and
`component_edit_request` hands them to the model. Research again only when the spec is missing a fact
the code cannot be written without — and then it is the datasheet, not a search for somebody else's
driver.

### What follows a kept fill

A kept fill is not the end of the flow: it moves to the record's **audit**. The next step is
`idf_component_audit` with the same `name` and no `root`, which answers whether the record the fill
left can be followed — the spec's kind, its device, the documents it stands on. Report its `problems`
in its own words; do not re-read the tree yourself, and do not treat the host test's pass as the
record's verdict. They are two answers about two things, and neither stands in for the other.

### If the person has moved on, say so and stop

This flow stays open after the add so that "yes, write it" reaches the same discipline that created
the component. If a turn is clearly about something else, answer that instead of filling.
"#;

/// The fill section for **one** component: [`COMPONENT_FILL_GUIDANCE`], behind a first line that
/// names the component, its kind and the library it lives in.
///
/// The line is not decoration. The turn that opens the fill usually carries no noun at all, and the
/// model has no other way to learn which component is meant: the add's identity is remembered by the
/// flow and stated here, so `name` in the edit call is a fact rather than a recollection.
pub fn component_fill_guidance(name: &str, kind: &str, root: &str) -> String {
    format!(
        "## Filling `{name}`\n\n\
         You are filling `{name}`, a **{kind}** component in the component library at `{root}`. It \
         exists as a skeleton the add wrote; its spec says what it should become, and its code is \
         what is missing.\n\n\
         {COMPONENT_FILL_GUIDANCE}"
    )
}

/// The guidance appended to the chat system prompt while the component flow is **auditing**: the
/// stage that begins when a fill of the component was kept.
///
/// It is short on purpose, and every rule in it is about *reading* rather than judging. The verdict
/// is `idf_component_audit`'s, computed by
/// [`provenance_problems`](crate::subsystems::project::component_provenance::provenance_problems) —
/// the same function a navigator row, the component pane and the shipped-spec test read. Asking the
/// model to decide whether a record is followable would be a second answer to a question that
/// already has one, and the two would agree until they did not. So the stage exists, the rule does
/// not move into the chat: the model forwards `problems` and offers the repair.
pub const COMPONENT_AUDIT_GUIDANCE: &str = r#"### The code passed; the record has not been read yet

A kept fill means the component's own host test accepted the code. It says nothing about the
**record** — the spec the graph holds, the kind its manifest states, the device, and the documents
its facts stand on. That is what `idf_component_audit` answers: one call, `name` set exactly, `root`
omitted. It reads and writes nothing, so it is always safe to call.

### Report its `problems`; add nothing of your own

`problems` is the whole finding, in the check's own words: one sentence per way the record cannot be
followed. Quote them. Do not add a finding it did not report, do not soften one it did, and do not
decide a verdict of your own — the same function draws the row and the pane, so a second opinion here
would be a second answer.

`problems: 0` at the top — an empty `problems` on this component's entry — is an answer, not a
missing one: say the record is followable and stop. It is **not** a claim that the device works. The
host test stands for the code and the audit stands for the record; saying one is the other is the one
thing this stage must not do.

### If there are problems, offer the correction — never invent one

`idf_component_repair` is the deterministic half: it records the part's own `device-facts` document
(`ident_of(part).md`) and nothing beside it. Call it with the same `name` when the person asks for the
record to be corrected. It refuses rather than half-fixing — no device, no shipped document of that
part's own, or any other problem with the spec — and a refusal writes nothing and carries its
`reason`.

On a refusal, quote the `reason` and name what only a person can decide: the prose, the invariants,
the roles and the device are the **contract**, and `idf_component_spec` is the door that changes them.
Do not write a document, do not invent a part number, and do not call the repair again hoping for a
different answer.

### A repair corrects the record; it does not re-decide it

`outcome: "repaired"` and `outcome: "clean"` both end this flow. `outcome: "refused"` does not: the
reason is what the next sentence answers, so report it and leave the person a way to answer it.

### If the person has moved on, say so and stop

The flow stayed open because the fill left one step, not because it owns the conversation. "Thanks,
that's fine" is an answer: give the record's report and stop.
"#;

/// The audit section for **one** component: [`COMPONENT_AUDIT_GUIDANCE`], behind a first line naming
/// the component, its kind and the library it lives in — the same structure as
/// [`component_fill_guidance`], for the same reason. The turn that follows a kept fill can be
/// "thanks" or "is its record complete?", and only the flow's state knows which component is meant.
pub fn component_audit_guidance(name: &str, kind: &str, root: &str) -> String {
    format!(
        "## Auditing `{name}`\n\n\
         You are auditing `{name}`, a **{kind}** component in the component library at `{root}`. Its \
         fill was kept — the code passed the component's own host test — and what is left is whether \
         the record can be followed.\n\n\
         {COMPONENT_AUDIT_GUIDANCE}"
    )
}

/// The tools a capture turn is allowed to use: what [`board_capture_guidance()`] and
/// [`chip_capture_guidance()`] tell the model to call, plus the read-backs those calls need
/// (`terminal_get_output`, `process_wait`).
///
/// A capture is a bounded workflow (research → write → validate → reload), so the model is handed
/// research and authoring tools and nothing else. Advertising the whole agent toolbelt instead let
/// a bare "capture a board" turn into eight rounds of `workspace/getFolders`, `filesystem_list`
/// and `terminal_execute` against the local repository: there was always one more directory to
/// look in, and the capture loop was never reached. With the repository withheld, an unnamed board
/// has nothing to explore — the model asks which board, as the guidance requires.
///
/// Both captures share this surface: a chip capture writes the same YAML through the same
/// `platform/*` tools, just one entry instead of two.
pub const CAPTURE_TOOLS: &[&str] = &[
    // Author the document.
    "platform/validate",
    "platform/write",
    "platforms/reload",
    // Name a capability the grammar does not have yet — a person's addition, not a way past a
    // refusal.
    "capabilities/add",
    // Research the vendor's page, wiki and the registry.
    "search/web",
    "search/web_extract",
    "search/wikipedia",
    "search/wikipedia_extract",
    "registry/search",
    "registry/component",
    // Extract a source the web tools cannot read (schematics via `pdftotext`).
    "process_spawn",
    "terminal_execute",
    "terminal_get_output",
    "process_wait",
];

/// The tools a `component/create` turn is allowed to use: the add, the fill, the record's own audit,
/// and the research the guidance tells the model to do first.
///
/// Deliberately not [`CAPTURE_TOOLS`]: a capture authors *platform* YAML through `platform/*`, while
/// a component is a **library** artifact written through `idf_add_component` and proved through
/// `idf_component_edit`'s host test. Sharing one list would put the platform writer in front of a
/// component turn and the component writer in front of a board turn. The research half is the same
/// on purpose — a driver's protocol and a board's pin table are both read off a datasheet.
///
/// The audit pair is the **end of the flow**, not a second gate: a kept fill says the code passed its
/// host test, and `idf_component_audit` says whether the record the fill left can be followed. It
/// belongs on this surface because a component turn is the only turn that has a fill to audit — and
/// because the audit's answer (`provenance_problems`) is the same one the row and the pane draw, so
/// the chat reports it rather than deciding it. `idf_component_repair` is beside it for the one
/// correction that is computable from the corpus.
pub const COMPONENT_CREATE_TOOLS: &[&str] = &[
    // Author the component: its skeleton and its spec.
    "idf_add_component",
    // Revise that spec when the fill shows it was wrong.
    "idf_component_spec",
    // Fill its code; kept only if the component's host test still passes.
    "idf_component_edit",
    // Read the record the fill left: whether it can be followed, in the check's own words.
    "idf_component_audit",
    // Correct it where the correction is computable — the part's own document, nothing beside it.
    "idf_component_repair",
    // Research the device: its own facts first, then the vendor, then the registry.
    "rag/search",
    "search/web",
    "search/web_extract",
    "search/wikipedia",
    "search/wikipedia_extract",
    "registry/search",
    "registry/component",
    // Extract a datasheet the web tools cannot read (via `pdftotext`).
    "process_spawn",
    "terminal_execute",
    "terminal_get_output",
    "process_wait",
];

/// The `board/capture` intent, shipped **in the binary** rather than read from a project's
/// `config/intents.json`.
///
/// Board authoring is foundation, not project data: opening a different project must not remove the
/// way to add a board. So this intent is seeded wherever the router looks — the shared knowledge
/// store in the app, the project graph in the CLI — and works with no config file on disk.
///
/// `handler` is deliberately empty: an empty handler is what makes the router answer
/// [`RouteResult::Chat`](crate::subsystems::planning::intent_router::RouteResult::Chat) while still
/// naming the intent, which is how the coordinator knows to append [`board_capture_guidance()`] to the
/// prompt. Give it a handler and the capture discipline never fires.
pub fn board_capture_intent() -> Value {
    json!({
        "name": "board/capture",
        "description": "Capture a board and its silicon into the platform catalogue",
        "patterns": [
            "capture a board",
            "capture board",
            "add a board",
            "add board",
            "new board",
            "board capture",
        ],
        "handler": "",
        "action": "capture_board",
        "priority": 6,
    })
}

/// The `chip/capture` intent, shipped **in the binary** for the same reason as
/// [`board_capture_intent`]: chip authoring is foundation, not project data.
///
/// `handler` is deliberately empty — an empty handler is what makes the router answer
/// [`RouteResult::Chat`](crate::subsystems::planning::intent_router::RouteResult::Chat) while still
/// naming the intent, which is how the coordinator knows to append [`chip_capture_guidance()`] and
/// narrow the tool surface. Give it a handler and the chip-capture discipline never fires.
///
/// The patterns mirror the board's so the two flows feel like one feature, but none of them
/// overlap: "add a board" and "add a chip" are different words, and so are their captures.
pub fn chip_capture_intent() -> Value {
    json!({
        "name": "chip/capture",
        "description": "Capture a chip and its silicon facts into the platform catalogue",
        "patterns": [
            "capture a chip",
            "capture chip",
            "add a chip",
            "add chip",
            "new chip",
            "chip capture",
        ],
        "handler": "",
        "action": "capture_chip",
        "priority": 6,
    })
}

/// The `component/create` intent, shipped **in the binary** for the same reason as
/// [`board_capture_intent`] and [`chip_capture_intent`]: authoring a component is foundation, not
/// project data. Opening a different project must not remove the way to grow the library.
///
/// `handler` is deliberately empty — an empty handler is what makes the router answer
/// [`RouteResult::Chat`](crate::subsystems::planning::intent_router::RouteResult::Chat) while still
/// naming the intent, which is how the coordinator knows to append [`COMPONENT_CREATE_GUIDANCE`]
/// and narrow the tool surface to [`COMPONENT_CREATE_TOOLS`]. Give it a handler and the component
/// discipline never fires.
///
/// The patterns are the component's own words: "add a component" is not "add a board", and the two
/// flows write different artifacts (`idf_add_component` vs `platform/write`).
///
/// More than one noun opens this flow: a person almost never asks for "a component" when they know
/// what they want — they ask for **a driver** or **a library**, the two kinds this flow writes.
/// Opening only on the word "component" meant "add a driver for the SHT20" fell through to
/// free-form chat, where the model had the library tools but not the guidance that says a driver's
/// registers come from the datasheet. So each kind's name is a pattern, with and without the article
/// ("add driver" is what a hurried sentence looks like) and with the verbs a person uses to author.
///
/// What that buys is a risk: "add a library" can also name one the **project should use**, which is a
/// `main/idf_component.yml` line rather than a component this library owns.
/// [`COMPONENT_CREATE_GUIDANCE`] carries that split, because a pattern cannot: the router matches
/// substrings, so the discriminating word would have to be "dependency", and a person who means
/// authoring does not type it.
pub fn component_create_intent() -> Value {
    json!({
        "name": "component/create",
        "description": "Create a component — a driver or a library — in the ESP-IDF component library",
        "patterns": [
            "create a component",
            "create component",
            "add a component",
            "add component",
            "new component",
            "make a component",
            "component create",
            "create a driver",
            "add a driver",
            "add driver",
            "new driver",
            "make a driver",
            "create a library",
            "add a library",
            "add library",
            "new library",
            "make a library",
        ],
        "handler": "",
        "action": "create_component",
        "priority": 6,
    })
}

/// The `application/create` intent, shipped **in the binary** for the same reason as the captures and
/// the component create: creating an application is foundation, not project data. Opening a different
/// project must not remove the way to create one.
///
/// `handler` is deliberately empty — an empty handler is what makes the router answer
/// [`RouteResult::Chat`](crate::subsystems::planning::intent_router::RouteResult::Chat) while still
/// naming the intent, which is how the coordinator knows to append [`APPLICATION_CREATE_GUIDANCE`],
/// narrow the surface to [`APPLICATION_CREATE_TOOLS`] and remember the flow across turns. Give it a
/// handler and the compose discipline never fires.
///
/// The patterns are the application's own words. They deliberately do not overlap a board capture or a
/// component create: "create an app" is not "create a component", and the two flows write different
/// artifacts (`createProject/ComposeApplication` vs `idf_add_component`).
///
/// **`"new app"` is deliberately absent.** The router matches by substring (`query.contains`), so that
/// pattern would also be inside *"let's take a new approach"* — a sentence that asks for neither flow
/// and would be claimed by this one. `"new application"` and `"an app that"` say the same thing
/// without the collision.
pub fn application_create_intent() -> Value {
    json!({
        "name": "application/create",
        "description": "Create an application — its composition — from a description and a board",
        "patterns": [
            "create an application",
            "create application",
            "new application",
            "make an application",
            "build an application",
            "application create",
            "create an app",
            "make an app",
            "build an app",
            // How a person asks for the thing when they are describing it rather than naming it:
            // "I want an app that reads a PM2.5 sensor and shows it".
            "an app that",
            // What a person says when the application is the product: "build a firmware app that
            // reads a sensor" names no other noun this router knows.
            "a firmware app",
            "firmware application",
        ],
        "handler": "",
        "action": "create_application",
        "priority": 6,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The router only reaches the capture discipline through a *chat-structured* intent, so the structure
    /// is the contract: an empty handler and patterns a person would actually type.
    #[test]
    fn the_board_capture_intent_is_chat_structured() {
        let intent = board_capture_intent();
        assert_eq!(intent["name"], "board/capture");
        assert_eq!(intent["handler"], "");
        assert_eq!(intent["action"], "capture_board");
        assert_eq!(intent["priority"], 6);

        let patterns = intent["patterns"].as_array().expect("patterns array");
        for expected in ["capture a board", "add a board", "new board"] {
            assert!(
                patterns.iter().any(|p| p == expected),
                "missing pattern {expected:?} in {patterns:?}"
            );
        }
    }

    /// The chip intent is the board intent's twin: same structure (empty handler, priority 6), its own
    /// name and action, and patterns a person would type for a chip rather than a board.
    #[test]
    fn the_chip_capture_intent_is_chat_structured() {
        let intent = chip_capture_intent();
        assert_eq!(intent["name"], "chip/capture");
        assert_eq!(intent["handler"], "");
        assert_eq!(intent["action"], "capture_chip");
        assert_eq!(intent["priority"], 6);

        let patterns = intent["patterns"].as_array().expect("patterns array");
        for expected in ["capture a chip", "add a chip", "new chip"] {
            assert!(
                patterns.iter().any(|p| p == expected),
                "missing pattern {expected:?} in {patterns:?}"
            );
        }
    }

    /// The two capture intents must not share a pattern: one prompt cannot start both flows.
    #[test]
    fn the_board_and_chip_capture_patterns_do_not_overlap() {
        let board = board_capture_intent();
        let chip = chip_capture_intent();
        let board_patterns = board["patterns"].as_array().unwrap();
        let chip_patterns = chip["patterns"].as_array().unwrap();
        for pattern in chip_patterns {
            assert!(
                !board_patterns.contains(pattern),
                "{pattern:?} belongs to both capture flows"
            );
        }
    }

    /// The component intent has the same chat structure and its own action; the prompt the **Add
    /// component…** button sends is one of its patterns, so the button lands in this flow — and so
    /// does the way a person asks for a component they already know the kind of.
    #[test]
    fn the_component_create_intent_is_chat_structured() {
        let intent = component_create_intent();
        assert_eq!(intent["name"], "component/create");
        assert_eq!(intent["handler"], "");
        assert_eq!(intent["action"], "create_component");
        assert_eq!(intent["priority"], 6);

        let patterns = intent["patterns"].as_array().expect("patterns array");
        for expected in [
            "create a component",
            "add a component",
            "new component",
            "add a driver",
            "add driver",
            "new driver",
            "add a library",
            "add library",
            "new library",
        ] {
            assert!(
                patterns.iter().any(|p| p == expected),
                "missing pattern {expected:?} in {patterns:?}"
            );
        }
    }

    /// Every trigger is matched against a lowercased query with `contains`, so an uppercase letter
    /// in a pattern is a pattern that can never fire — a flow silently unreachable, with nothing in
    /// the logs that reads as a mistake.
    #[test]
    fn every_authoring_trigger_can_actually_match() {
        for intent in [
            board_capture_intent(),
            chip_capture_intent(),
            component_create_intent(),
            application_create_intent(),
        ] {
            let name = intent["name"].to_string();
            let patterns = intent["patterns"].as_array().expect("patterns array");
            assert!(!patterns.is_empty(), "{name} has no patterns");
            for pattern in patterns {
                let pattern = pattern.as_str().expect("a pattern string");
                assert!(!pattern.is_empty(), "{name} has an empty pattern");
                assert_eq!(
                    pattern.to_lowercase(),
                    pattern,
                    "{name}'s {pattern:?} has a capital: the query is lowercased before the match"
                );
            }
        }
    }

    /// One prompt cannot start two authoring flows: the component patterns must not collide with a
    /// board or a chip capture.
    #[test]
    fn the_component_create_patterns_do_not_overlap_a_capture() {
        let component = component_create_intent();
        let component_patterns = component["patterns"].as_array().unwrap();
        for capture in [board_capture_intent(), chip_capture_intent()] {
            let capture_patterns = capture["patterns"].as_array().unwrap();
            for pattern in component_patterns {
                assert!(
                    !capture_patterns.contains(pattern),
                    "{pattern:?} belongs to both authoring flows"
                );
            }
        }
    }

    /// The router matches **substrings**, so equality is not the collision to guard: a pattern that
    /// is contained in another flow's pattern means one sentence starts both flows, and which one
    /// wins is the order the graph happened to return. "add a driver" must not live inside anything
    /// a capture matches.
    #[test]
    fn no_authoring_pattern_is_contained_in_another_flow() {
        let flows = [
            ("board/capture", board_capture_intent()),
            ("chip/capture", chip_capture_intent()),
            ("component/create", component_create_intent()),
            ("application/create", application_create_intent()),
        ];
        for (name, intent) in &flows {
            let own = intent["patterns"].as_array().unwrap();
            for (other_name, other) in &flows {
                if other_name == name {
                    continue;
                }
                let theirs = other["patterns"].as_array().unwrap();
                for pattern in own {
                    let pattern = pattern.as_str().unwrap();
                    for other_pattern in theirs {
                        let other_pattern = other_pattern.as_str().unwrap();
                        assert!(
                            !other_pattern.contains(pattern),
                            "{pattern:?} ({name}) is inside {other_pattern:?} ({other_name}): \
                             that sentence would start both"
                        );
                    }
                }
            }
        }
    }

    /// A component turn writes through the component tools, never through the platform writer: the
    /// two tool surfaces are the other half of the intent decision.
    ///
    /// The audit pair is part of that surface because a component turn is the only one that has a
    /// fill to audit. They are the flow's **end**, not a second gate: `idf_component_audit` answers
    /// whether the record a kept fill left can be followed, in the same words the row and the pane
    /// use. A flow that could not reach it could not finish.
    #[test]
    fn the_component_tools_are_the_component_surface() {
        assert!(COMPONENT_CREATE_TOOLS.contains(&"idf_add_component"));
        assert!(COMPONENT_CREATE_TOOLS.contains(&"idf_component_spec"));
        assert!(COMPONENT_CREATE_TOOLS.contains(&"idf_component_edit"));
        assert!(COMPONENT_CREATE_TOOLS.contains(&"idf_component_audit"));
        assert!(COMPONENT_CREATE_TOOLS.contains(&"idf_component_repair"));
        assert!(COMPONENT_CREATE_TOOLS.contains(&"rag/search"));
        for platform_tool in ["platform/write", "platform/validate", "platforms/reload"] {
            assert!(
                !COMPONENT_CREATE_TOOLS.contains(&platform_tool),
                "{platform_tool} belongs to a capture, not a component create"
            );
        }
    }

    /// The application intent has the same chat structure, and the prompt the **New application…** action
    /// sends is one of its patterns — so the button lands in the compose flow rather than in ordinary
    /// chat with a create tool somewhere on the belt.
    #[test]
    fn the_application_create_intent_is_chat_structured() {
        let intent = application_create_intent();
        assert_eq!(intent["name"], "application/create");
        assert_eq!(intent["handler"], "");
        assert_eq!(intent["action"], "create_application");
        assert_eq!(intent["priority"], 6);

        let patterns = intent["patterns"].as_array().expect("patterns array");
        for expected in [
            "create an application",
            "new application",
            "create an app",
            "an app that",
            "a firmware app",
        ] {
            assert!(
                patterns.iter().any(|p| p == expected),
                "missing pattern {expected:?} in {patterns:?}"
            );
        }
    }

    /// The flow's two doors are on its surface, the tree doors are there for the person who asks for
    /// them, and the writer of another flow's artifact is not.
    #[test]
    fn the_application_tools_are_the_application_surface() {
        assert!(APPLICATION_CREATE_TOOLS.contains(&"createProject/BriefApplication"));
        assert!(APPLICATION_CREATE_TOOLS.contains(&"createProject/ComposeApplication"));
        for tree_tool in [
            "createProject/Scaffold",
            "createProject/Fill",
            "createProject/VerifyApplication",
            "createProject/FinalizeManifest",
            "createProject/BuildComposition",
        ] {
            assert!(
                APPLICATION_CREATE_TOOLS.contains(&tree_tool),
                "{tree_tool} is the person's next request, so it belongs on this surface"
            );
        }
        for other in ["platform/write", "idf_add_component"] {
            assert!(
                !APPLICATION_CREATE_TOOLS.contains(&other),
                "{other} writes another flow's artifact"
            );
        }
    }

    /// The fill section has to **name the component**. The turn that opens it is typically "yes
    /// please" — no noun, no kind, no library — so this line is the only thing that tells the model
    /// what it is filling, and the rules behind it are what make the fill land rather than be
    /// claimed.
    #[test]
    fn the_fill_guidance_names_the_component_it_is_filling() {
        let guidance = component_fill_guidance("rolling_average", "library", "/tmp/lib-scratch");
        assert!(
            guidance.starts_with("## Filling `rolling_average`"),
            "the component has to be the first thing said: {guidance}"
        );
        assert!(
            guidance.contains("**library**") && guidance.contains("/tmp/lib-scratch"),
            "it states the kind and the library the add reported: {guidance}"
        );

        // The rules the failure modes need: the skeleton is not the component, the fill is one
        // call, the gate is the host test, and the verdict is reported in the tool's words.
        for rule in [
            "A skeleton is not the component",
            "`idf_component_edit`",
            "host test",
            "rolled back",
            "files_reverted",
            "HostOnly",
        ] {
            assert!(guidance.contains(rule), "missing `{rule}` in: {guidance}");
        }
        // A fill needs the component's own tools — and the create still owns the add, so the
        // surface check above stays the one place that decides which tools a component turn sees.
        assert!(
            !guidance.contains("platform/write"),
            "a fill must not send the model to the platform writer: {guidance}"
        );
    }

    /// The audit section names the component for the same reason the fill's does — the turn that
    /// opens it is usually "thanks" or "is its record complete?", naming nothing — and, more
    /// importantly, it keeps the **verdict** in the tool. A test that only checked "names the
    /// component" would pass with rules that let a model re-derive the check in prose, which is the
    /// failure this stage exists to avoid: one answer, three doors (row, pane, tool).
    #[test]
    fn the_audit_guidance_names_the_component_and_leaves_the_verdict_to_the_tool() {
        let guidance = component_audit_guidance("rolling_average", "library", "/tmp/lib-scratch");
        assert!(
            guidance.starts_with("## Auditing `rolling_average`"),
            "the component has to be the first thing said: {guidance}"
        );
        assert!(
            guidance.contains("**library**") && guidance.contains("/tmp/lib-scratch"),
            "it states the kind and the library the flow carries: {guidance}"
        );
        for rule in [
            // The read that answers it, and the correction that is computable.
            "`idf_component_audit`",
            "`idf_component_repair`",
            "`problems`",
            // The split this stage must not blur: the gate proves the code, the audit the record.
            "host test",
            "record",
            // A refusal is an answer, and the contract is what only a person changes.
            "refused",
            "`idf_component_spec`",
        ] {
            assert!(guidance.contains(rule), "missing `{rule}` in: {guidance}");
        }
        // The rule stays in the tool: the model forwards `problems` rather than deciding them.
        assert!(
            guidance.contains("Do not add a finding it did not report"),
            "the audit's findings must be reported, not re-derived: {guidance}"
        );
        assert!(
            !guidance.contains("platform/write"),
            "an audit must not send the model to the platform writer: {guidance}"
        );
    }

    fn valid_chip() -> String {
        "id: esp32test\nname: ESP32-Test\nos: esp-idf\nfamily: esp32\n\
         library_hints: \"- IDF target esp32test\"\n\
         architecture:\n  cpu_family: xtensa\n  cpu: esp32test\n  endian: little\n  \
         target_triple: xtensa-esp32test-espidf\n\
         capabilities:\n  radio:\n    wifi: { standard: \"802.11bgn\", bands: [\"2.4g\"] }\n"
            .to_string()
    }

    fn valid_board() -> String {
        "id: test-board\nname: Test Board\nos: esp-idf\nchip: esp32test\n\
         realized:\n  io:\n    usb: { role: device }\n\
         devices:\n  imu: { roles: [sensing.imu], part: BMI270, bus: i2c_internal, address: \"0x69\" }\n\
         pins:\n  led: { pin: GPIO8 }\n"
            .to_string()
    }

    /// A chip validates, and `preview` is the seeder's own input — the names the graph will hold,
    /// not a second interpretation of the YAML.
    #[test]
    fn a_valid_chip_validates_with_a_seeder_preview() {
        let out = validate_text(Some("chip"), &valid_chip());
        assert_eq!(out["ok"], json!(true), "{out}");
        assert_eq!(out["kind"], json!("chip"));
        assert_eq!(out["preview"]["capabilities"], json!(["radio.wifi"]));
        assert_eq!(out["refusals"], json!([]));
        assert_eq!(out["missing"], json!([]));
        assert_eq!(out["schema_error"], Value::Null);
    }

    /// A chip's core set is fixed and **enforced**: an omitted `architecture` is refused with every
    /// absent field named, not accepted because `Platform` defaults the block — the drift that let
    /// the companion entries carry capabilities alone.
    #[test]
    fn a_chip_without_architecture_is_refused_by_named_field() {
        let yaml = "id: esp32test\nname: ESP32-Test\nos: esp-idf\nfamily: esp32\n\
                    library_hints: \"- IDF target esp32test\"\n\
                    capabilities:\n  radio:\n    wifi: { standard: \"802.11bgn\", bands: [\"2.4g\"] }\n";
        let out = validate_text(Some("chip"), yaml);
        assert_eq!(out["ok"], json!(false), "{out}");
        assert!(
            out["schema_error"].is_null(),
            "the typed structure parses; it is the core set that refuses: {out}"
        );
        let missing = out["missing"].as_array().unwrap();
        for field in [
            "architecture.cpu_family",
            "architecture.cpu",
            "architecture.endian",
            "architecture.target_triple",
        ] {
            assert!(
                missing.iter().any(|m| m == field),
                "{field} must be named: {out}"
            );
        }
    }

    /// `family` and `library_hints` are part of the same fixed set, and the report is exact: a
    /// present `architecture` is not named.
    #[test]
    fn a_chip_without_family_or_library_hints_is_refused_by_name() {
        let yaml = "id: esp32test\nname: ESP32-Test\nos: esp-idf\n\
                    architecture:\n  cpu_family: xtensa\n  cpu: esp32test\n  endian: little\n  \
                    target_triple: xtensa-esp32test-espidf\n\
                    capabilities:\n  radio:\n    wifi: { standard: \"802.11bgn\", bands: [\"2.4g\"] }\n";
        let out = validate_text(Some("chip"), yaml);
        assert_eq!(out["ok"], json!(false), "{out}");
        let missing = out["missing"].as_array().unwrap();
        for field in ["family", "library_hints"] {
            assert!(
                missing.iter().any(|m| m == field),
                "{field} must be named: {out}"
            );
        }
        assert!(
            !missing
                .iter()
                .any(|m| m.as_str().unwrap_or("").starts_with("architecture.")),
            "a present architecture must not be named: {out}"
        );
    }

    /// The hints are stated in either spelling, and either way they have to say something: an empty
    /// list is a chip nobody has researched, the same as an absent key.
    #[test]
    fn a_chip_states_its_hints_in_either_spelling_and_never_empty() {
        let base = "id: esp32test\nname: ESP32-Test\nos: esp-idf\nfamily: esp32\n\
                    architecture:\n  cpu_family: xtensa\n  cpu: esp32test\n  endian: little\n  \
                    target_triple: xtensa-esp32test-espidf\n\
                    capabilities:\n  radio:\n    wifi: { standard: \"802.11bgn\", bands: [\"2.4g\"] }\n";

        let records = format!(
            "{base}library_hints:\n  - text: IDF target esp32test\n    \
             source: https://docs.espressif.com/esp32\n    confirmed: true\n"
        );
        let out = validate_text(Some("chip"), &records);
        assert_eq!(out["ok"], json!(true), "{out}");
        assert_eq!(out["missing"], json!([]), "{out}");

        let empty = format!("{base}library_hints: []\n");
        let out = validate_text(Some("chip"), &empty);
        assert_eq!(out["missing"], json!(["library_hints"]), "{out}");
    }

    /// A board infers its kind from the blocks it declares, so the agent does not have to repeat
    /// what the document already says. The chip core set does not apply to it: a board gets its
    /// architecture from the chip it names.
    #[test]
    fn a_valid_board_is_inferred_from_its_blocks() {
        let out = validate_text(None, &valid_board());
        assert_eq!(out["ok"], json!(true), "{out}");
        assert_eq!(out["kind"], json!("board"));
        assert_eq!(
            out["missing"],
            json!([]),
            "the chip core set must not refuse a board: {out}"
        );
        assert!(
            out["preview"]["realizes"].as_array().is_some(),
            "the board's realized capabilities are previewed: {out}"
        );
        assert!(
            out["preview"]["devices"].as_array().is_some(),
            "its parts are previewed: {out}"
        );
    }

    /// The refusal names the capability as the seeder would — a typo is not a silent absence.
    #[test]
    fn an_unknown_capability_is_refused_by_name() {
        let yaml = valid_chip().replace("wifi:", "wiffi:");
        let out = validate_text(Some("chip"), &yaml);
        assert_eq!(out["ok"], json!(false), "{out}");
        assert!(
            out["refusals"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r == "capabilities: radio.wiffi"),
            "{out}"
        );
    }

    /// A device role is a capability path, so a misspelled one is refused per role.
    #[test]
    fn an_unknown_device_role_is_refused_by_name() {
        let yaml = valid_board().replace("sensing.imu", "sensing.miu");
        let out = validate_text(Some("board"), &yaml);
        assert_eq!(out["ok"], json!(false), "{out}");
        assert!(
            out["refusals"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r.as_str().unwrap_or("").contains("imu (role sensing.miu)")),
            "{out}"
        );
    }

    /// Syntax is the first layer, and it reports a parse error rather than a schema one.
    #[test]
    fn malformed_yaml_reports_a_parse_error() {
        let out = validate_text(Some("chip"), "id: [unclosed");
        assert_eq!(out["ok"], json!(false), "{out}");
        assert!(
            out["parse_error"].as_str().is_some_and(|s| !s.is_empty()),
            "{out}"
        );
    }

    /// A document that parses but cannot become a `Platform` is caught here rather than skipped
    /// silently by the validator.
    #[test]
    fn a_missing_required_field_is_a_schema_error() {
        let out = validate_text(Some("chip"), "id: x\nname: X\n");
        assert_eq!(out["ok"], json!(false), "{out}");
        assert!(
            out["schema_error"]
                .as_str()
                .is_some_and(|s| s.contains("os")),
            "{out}"
        );
    }

    /// The guidance names the vocabulary — the exact paths and their structures — and says a capability
    /// is **nested by category** in `capabilities:`/`realized:`, so a capture writes
    /// `radio: { wifi: }` rather than the refused flat key `radio.wifi: { ... }`. Both captures get
    /// the same table.
    #[test]
    fn the_capture_guidance_names_the_capability_vocabulary() {
        for guidance in [board_capture_guidance(), chip_capture_guidance()] {
            for expected in ["radio.wifi", "io.usb", "io.buses", "sensing.temperature"] {
                assert!(
                    guidance.contains(expected),
                    "missing `{expected}` in: {guidance}"
                );
            }
            assert!(
                guidance.contains("ports: int, role: enum[host, device, otg]"),
                "the structure travels with the name: {guidance}"
            );
        }
    }

    /// The table gives names, but it is the *structure of the key* the model got wrong: it wrote the
    /// dotted path as one key and was refused as an unknown category. So the guidance has to say the
    /// nesting out loud — category outer, capability beneath — with an example, for both captures.
    #[test]
    fn the_capture_guidance_teaches_nested_capability_keys() {
        for guidance in [board_capture_guidance(), chip_capture_guidance()] {
            assert!(
                guidance.contains("nested by category"),
                "the nesting rule is stated: {guidance}"
            );
            assert!(
                guidance.contains("radio: { wifi:"),
                "a nested example shows the key structure: {guidance}"
            );
            assert!(
                guidance.contains("one dotted key") && guidance.contains("unknown category"),
                "the flat key's refusal is named: {guidance}"
            );
        }
    }

    /// `library_hints` is prose a model reads as authoritative and no schema can falsify, so its
    /// provenance rides **on the record** — both captures must be told the record form (`text`,
    /// `source`, `confirmed`), that `confirmed` without a `source` is refused, that an unsourced
    /// assertion is to be left out, and that the old `# Source:` comment is not the carrier.
    #[test]
    fn the_capture_guidance_requires_provenance_records_on_library_hints() {
        for guidance in [board_capture_guidance(), chip_capture_guidance()] {
            for expected in ["- text:", "source:", "confirmed: true", "confirmed: false"] {
                assert!(
                    guidance.contains(expected),
                    "the record form `{expected}` is stated: {guidance}"
                );
            }
            assert!(
                guidance.contains("unsourced assertion"),
                "an unmarked fact is named for what it is: {guidance}"
            );
            assert!(
                guidance.contains("never a `# Source:` comment"),
                "the guidance says a comment is not the carrier: {guidance}"
            );
            assert!(
                guidance.contains("`confirmed` with no `source`")
                    && guidance.contains("unconfirmed"),
                "the refusal and the report are both named: {guidance}"
            );
        }
    }

    /// A fact marked `confirmed` must name its origin; the refusal is the catalogue schema's own rule, so
    /// `platform/validate` and the catalogue load cannot disagree about it.
    #[test]
    fn a_confirmed_fact_without_a_source_is_refused() {
        let unsourced = format!(
            "{}library_hints:\n  - text: a strapping pin\n    confirmed: true\n",
            valid_board()
        );
        let out = validate_text(Some("board"), &unsourced);
        assert_eq!(out["ok"], json!(false), "{out}");
        assert!(
            out["refusals"]
                .as_array()
                .expect("refusals")
                .iter()
                .any(|r| r.as_str().is_some_and(|r| r.contains("names no `source`"))),
            "the confirmation is refused for not naming what it confirmed: {out}"
        );
    }

    /// An origin that is stated but **not** confirmed is honest: it is reported in `unconfirmed`
    /// and does not refuse the document.
    #[test]
    fn an_unconfirmed_fact_with_a_source_is_reported_not_refused() {
        let yaml = format!(
            "{}\nlibrary_hints:\n  - text: a strapping pin\n    source: schematic p.2\n    \
             confirmed: false\nprovenance:\n  pins.led:\n    source: schematic p.1\n    \
             confirmed: false\n",
            valid_board()
        );
        let out = validate_text(Some("board"), &yaml);
        assert_eq!(out["ok"], json!(true), "{out}");
        assert_eq!(
            out["unconfirmed"],
            json!(["library_hints[0]", "pins.led"]),
            "both unconfirmed facts are named, and nothing else: {out}"
        );
    }

    /// A refusal is self-correcting: the response echoes the vocabulary, in the same envelope the
    /// `capabilities/vocabulary` RPC returns, so the model can pick a real name instead of guessing.
    #[test]
    fn a_refused_validate_echoes_the_vocabulary() {
        let yaml = valid_chip().replace("wifi:", "wiffi:");
        let out = validate_text(Some("chip"), &yaml);
        assert_eq!(out["ok"], json!(false), "{out}");
        let categories = out["vocabulary"]["categories"]
            .as_array()
            .expect("a refusal echoes the vocabulary");
        let io = categories
            .iter()
            .find(|c| c["category"] == json!("io"))
            .expect("io is a category");
        assert!(
            io["capabilities"]
                .as_array()
                .unwrap()
                .iter()
                .any(|p| p == "io.usb"),
            "the echo offers the real name: {io}"
        );
    }

    /// A capability of the wrong **structure** is refused too — the half the vocabulary's own header
    /// calls "strict on structure". `io.usb` takes `ports`/`role`, not `device`.
    #[test]
    fn a_capability_of_the_wrong_structure_is_refused() {
        let yaml = valid_board().replace("usb: { role: device }", "usb: { device: true }");
        let out = validate_text(Some("board"), &yaml);
        assert_eq!(out["ok"], json!(false), "{out}");
        let structure_refused = out["refusals"].as_array().unwrap().iter().any(|r| {
            r.as_str()
                .unwrap_or("")
                .contains("io.usb: unknown property `device`")
        });
        assert!(structure_refused, "{out}");
        assert!(
            out["vocabulary"]["categories"].as_array().is_some(),
            "a structure refusal echoes the vocabulary too: {out}"
        );
    }

    /// The id is the graph node name: a bare stem, with no separator and no `..`.
    #[test]
    fn an_id_is_a_bare_stem() {
        assert_eq!(bare_id("m5stack-core-s3").unwrap(), "m5stack-core-s3");
        assert_eq!(bare_id("waveshare.yaml").unwrap(), "waveshare.yaml");
        assert_eq!(bare_id("  spaced  ").unwrap(), "spaced");
        for bad in ["../evil", "a/b", "a\\b", "..", "", "a b"] {
            assert!(bare_id(bad).is_err(), "{bad:?} should be refused");
        }
    }

    /// A real graph actor, in memory: a write goes through the same writer the app runs, so what
    /// these tests prove is the path a capture takes rather than a stand-in for it.
    async fn spawn_graph(name: &str) -> mpsc::Sender<MemoryGraphMessage> {
        use spire_core::actors::Actor;
        let dir = std::env::temp_dir().join(format!("spire-write-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (tx, rx) = mpsc::channel(64);
        let _join = spire_core::actors::MemoryGraphActor::new().spawn(rx);
        let (t, r) = tokio::sync::oneshot::channel();
        tx.send(MemoryGraphMessage::InitializeInMemory {
            data_dir: dir,
            reply_to: t,
        })
        .await
        .expect("send init");
        r.await.expect("init reply").expect("init ok");
        tx
    }

    /// `platform/write` is not a way around validation: refused content reaches neither the graph
    /// nor anything else, and the diagnostic comes back so the model can fix it.
    #[tokio::test]
    async fn a_write_refuses_content_validation_would_refuse() {
        let graph = spawn_graph("write-refused").await;
        let yaml = valid_chip().replace("wifi:", "wiffi:");
        let out = write(
            &graph,
            &json!({
                "kind": "chip",
                "content": yaml,
            }),
        )
        .await
        .unwrap();
        assert_eq!(out["ok"], json!(false), "{out}");
        assert_eq!(out["written"], json!(false));
        assert_eq!(out["validation"]["ok"], json!(false));
    }

    /// The write lands **in the graph** — the record — and reports no file, because there is no file
    /// to write. It refuses to clobber by default and replaces with `overwrite: true`.
    #[tokio::test]
    async fn a_write_lands_in_the_graph_and_reports_no_file() {
        let _lock = crate::PLATFORM_CATALOGUE_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let graph = spawn_graph("write-board").await;

        let first = write(
            &graph,
            &json!({ "kind": "board", "content": valid_board() }),
        )
        .await
        .unwrap();
        assert_eq!(first["ok"], json!(true), "{first}");
        assert_eq!(first["written"], json!(true));
        assert_eq!(first["graph"], json!(true));
        assert!(
            first.get("path").is_none() && first.get("bytes").is_none(),
            "a write reports no file: {first}"
        );

        // The record: the graph holds the entry, capability blocks included.
        let held = crate::platform_catalogue::resolve(&graph, "test-board")
            .await
            .expect("read the catalogue")
            .expect("the board is in the graph");
        assert_eq!(held.id, "test-board");
        let blocks = held.blocks.as_ref().expect("the blocks travelled");
        assert_eq!(blocks["pins"]["led"]["pin"], "GPIO8");

        let again = write(
            &graph,
            &json!({ "kind": "board", "content": valid_board() }),
        )
        .await
        .unwrap();
        assert_eq!(again["ok"], json!(false), "{again}");
        assert_eq!(again["written"], json!(false));
        assert!(
            again["error"].as_str().unwrap_or("").contains("already exists"),
            "the refusal names the clash: {again}"
        );

        let replaced = write(
            &graph,
            &json!({
                "kind": "board",
                "content": valid_board(),
                "overwrite": true,
            }),
        )
        .await
        .unwrap();
        assert_eq!(replaced["ok"], json!(true), "{replaced}");
    }

    /// A chip write lands in the **graph** like any other entry, and the same clobber rules apply.
    #[tokio::test]
    async fn a_chip_write_lands_in_the_graph() {
        let _lock = crate::PLATFORM_CATALOGUE_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let graph = spawn_graph("write-chip").await;

        let first = write(&graph, &json!({ "kind": "chip", "content": valid_chip() }))
            .await
            .unwrap();
        assert_eq!(first["ok"], json!(true), "{first}");
        assert_eq!(first["written"], json!(true));
        assert!(
            crate::platform_catalogue::resolve(&graph, "esp32test")
                .await
                .expect("read the catalogue")
                .is_some(),
            "the chip is not in the graph"
        );
        let again = write(&graph, &json!({ "kind": "chip", "content": valid_chip() }))
            .await
            .unwrap();
        assert_eq!(
            again["written"],
            json!(false),
            "clobber is refused: {again}"
        );

        let replaced = write(
            &graph,
            &json!({
                "kind": "chip",
                "content": valid_chip(),
                "overwrite": true,
            }),
        )
        .await
        .unwrap();
        assert_eq!(replaced["ok"], json!(true), "{replaced}");
    }

    /// Attaching a picture copies it into the board store under its bare file name — the file is
    /// the board's face, and the graph holds its absolute path.
    #[test]
    fn a_picture_is_copied_beside_the_board_store() {
        let tmp = tempfile::tempdir().unwrap();
        let boards = tmp.path().join("boards");
        std::fs::create_dir_all(&boards).unwrap();
        let source_dir = tmp.path().join("chosen");
        std::fs::create_dir_all(&source_dir).unwrap();
        let picture = source_dir.join("photo.png");
        std::fs::write(&picture, b"\x89PNG").unwrap();

        let dest = attach_image(&boards, &picture).unwrap();
        assert_eq!(dest, boards.join("photo.png"));
        assert!(dest.exists(), "the picture was copied beside the board");
        assert!(picture.exists(), "the original must be copied, not moved");
    }

    /// The picture name is confined to the board store: no separators, and only image extensions.
    #[test]
    fn a_picture_name_is_a_bare_image_file() {
        for good in ["board.png", "photo.JPG", "x.webp", "shot.HEIC"] {
            assert!(
                safe_image_filename(good).is_ok(),
                "{good} should be accepted"
            );
        }
        for bad in [
            "../evil.png",
            "a/b.png",
            "a\\b.png",
            "notes.txt",
            "board",
            "",
        ] {
            assert!(
                safe_image_filename(bad).is_err(),
                "{bad:?} should be refused"
            );
        }
    }

    /// A non-image never reaches the board store: nothing is copied beside the board.
    #[test]
    fn attaching_a_non_image_copies_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let boards = tmp.path().join("boards");
        std::fs::create_dir_all(&boards).unwrap();
        let notes = tmp.path().join("notes.txt");
        std::fs::write(&notes, b"hello").unwrap();

        assert!(attach_image(&boards, &notes).is_err());
        assert!(
            !boards.join("notes.txt").exists(),
            "a non-image must never land in the board store"
        );
    }
}
