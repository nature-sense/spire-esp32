// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! Board-authoring tools — `platform/validate`, `platform/write`, `platforms/reload`.
//!
//! These are the three primitives the `board/capture` intent needs to do what used to happen
//! outside the app: turn researched facts into catalogue YAML, check them against the same
//! vocabulary the seeder uses, and make the graph see the result without a restart.
//!
//! `platform/validate` and `platform/write` are graph-free and registered by
//! [`build_default_registry`](crate::actors::build_default_registry). `platforms/reload` needs the
//! graph the startup phase seeded, so the composer registers it separately
//! ([`register_platform_reload`](crate::actors::register_platform_reload)) with that exact sender.

use crate::capability_vocabulary::{seeder_input, unknown_device_roles, unknown_names};
use crate::platform::Platform;
use serde_json::{json, Value};
use spire_core::actors::tool_providers::ToolHandler;
use spire_core::actors::ToolInfo;
use spire_core::subsystems::graph::memory_graph::MemoryGraphMessage;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::mpsc;

/// The blocks the seeder consumes, read out of a parsed YAML document.
const CAPABILITY_BLOCKS: [&str; 5] = ["capabilities", "realized", "pins", "companions", "devices"];

/// Definitions for the tools that need no graph (`platform/validate`, `platform/write`).
pub fn static_tool_definitions() -> Vec<ToolInfo> {
    vec![
        ToolInfo {
            name: "platform/validate".to_string(),
            description: "Validate a board or chip definition *before* writing it. Pass either `yaml` \
                          (inline) or `path` (a file) — not both. Checks the YAML parses, the typed \
                          `Platform` shape is complete (`id`, `name`, `os`), and every capability and \
                          device role is in the vocabulary. Returns `{ok, refusals, schema_error, \
                          parse_error, preview}`: `preview` is exactly what the graph seeder would \
                          store, so a refusal here is the same refusal the catalogue would give."
                .to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "yaml": {
                        "type": "string",
                        "description": "The YAML text to validate (mutually exclusive with `path`)"
                    },
                    "path": {
                        "type": "string",
                        "description": "A YAML file to validate (mutually exclusive with `yaml`)"
                    },
                    "kind": {
                        "type": "string",
                        "enum": ["board", "chip"],
                        "description": "Entry kind; inferred from `chip`/`realized`/`devices`/`pins` when omitted"
                    }
                }
            }),
        },
        ToolInfo {
            name: "platform/write".to_string(),
            description: "Write a validated board or chip definition into the catalogue. `kind` picks \
                          the store (`boards/` or `chips/`), `content` is the YAML, and `id` defaults to \
                          the YAML's own `id:`. Refuses to write anything `platform/validate` would \
                          refuse, refuses a path escape, and will not replace an existing file unless \
                          `overwrite: true`. Follow it with `platforms/reload`."
                .to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "kind": { "type": "string", "enum": ["board", "chip"] },
                    "content": { "type": "string", "description": "The YAML text to write" },
                    "id": {
                        "type": "string",
                        "description": "File stem; defaults to the YAML's `id:` and must match it when given"
                    },
                    "overwrite": {
                        "type": "boolean",
                        "description": "Replace an existing file (default false)"
                    }
                },
                "required": ["kind", "content"]
            }),
        },
    ]
}

/// The definition of `platforms/reload` — registered separately because it needs the graph.
pub fn reload_tool_definition() -> ToolInfo {
    ToolInfo {
        name: "platforms/reload".to_string(),
        description: "Re-seed the platform catalogue from `boards/` and `chips/` into the graph. \
                      Idempotent: the previous platform, capability, pin and device nodes are \
                      replaced. Pass `board` to get that board's resolved profile back in the same \
                      call — the read-back a capture uses to prove the entry it just wrote resolves \
                      as intended."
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

/// The handler for the graph-free tools. `platform/validate` never writes; `platform/write` is the
/// one call that touches a store, and it validates first.
pub fn static_handler(name: String) -> ToolHandler {
    Arc::new(move |args| {
        let name = name.clone();
        Box::pin(async move {
            match name.as_str() {
                "platform/validate" => validate(&args),
                "platform/write" => write(&args),
                other => Err(format!("platform tool not handled here: {other}")),
            }
        })
    })
}

/// The `platforms/reload` handler — bound to the graph the startup phase seeded.
pub fn reload_handler(graph_tx: mpsc::Sender<MemoryGraphMessage>) -> ToolHandler {
    Arc::new(move |args| {
        let tx = graph_tx.clone();
        Box::pin(async move {
            let count = crate::actors::platform_codec::seed_platforms(&tx).await?;
            let mut out = json!({ "ok": true, "count": count });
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

/// The inline text and where it came from — `path` and `yaml` are mutually exclusive, because two
/// inputs would leave the caller guessing which one was checked.
fn read_input(args: &Value) -> Result<(String, String), String> {
    match (arg_str(args, "yaml"), arg_str(args, "path")) {
        (Some(yaml), None) => Ok((yaml, "inline".to_string())),
        (None, Some(path)) => {
            let path = PathBuf::from(&path);
            let text = std::fs::read_to_string(&path)
                .map_err(|e| format!("platform/validate: cannot read {}: {e}", path.display()))?;
            Ok((text, path.display().to_string()))
        }
        (Some(_), Some(_)) => {
            Err("platform/validate: pass either `yaml` or `path`, not both".to_string())
        }
        (None, None) => {
            Err("platform/validate: pass `yaml` (inline) or `path` (a file)".to_string())
        }
    }
}

/// Validate one document and return the diagnostic the tool surfaces.
///
/// This is the same check the seeder performs, in the same order: a YAML syntax error, then the
/// typed `Platform` shape, then the vocabulary. The `preview` is the seeder's own input
/// ([`seeder_input`]), so a value the model inspects here is the value the graph will hold.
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
                "refusals": [],
                "preview": Value::Null,
            });
        }
    };

    let kind = entry_kind(&doc, kind_hint);
    // The loader's own deserialisation: a missing `os` (or a malformed `architecture`) would make
    // `Platform::load` skip the file silently, which reads exactly like "no such board".
    let schema_error = serde_yaml::from_str::<Platform>(text)
        .err()
        .map(|e| e.to_string());

    let mut refusals: Vec<String> = Vec::new();
    for key in ["capabilities", "realized"] {
        if let Some(block) = doc.get(key) {
            refusals.extend(
                unknown_names(block)
                    .into_iter()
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

    let preview = seeder_input(&blocks_of(&doc));
    let ok = schema_error.is_none() && refusals.is_empty();

    json!({
        "ok": ok,
        "kind": kind,
        "id": doc.get("id"),
        "name": doc.get("name"),
        "parse_error": Value::Null,
        "schema_error": schema_error,
        "refusals": refusals,
        "preview": preview,
    })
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

/// The capability blocks of a parsed document, in the shape [`seeder_input`] consumes.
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

fn write(args: &Value) -> Result<Value, String> {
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

    // A file the seeder would refuse must never reach the store: validate with the same rules,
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

    let declared_id = validation["id"].as_str().ok_or_else(|| {
        "platform/write: the YAML has no string `id:` — the file name is derived from it"
            .to_string()
    })?;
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

    let filename = safe_filename(&id)?;
    let dir = store_for(&kind);
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("platform/write: cannot create {}: {e}", dir.display()))?;
    let path = dir.join(&filename);
    // `safe_filename` admits no separator, so the join cannot escape `dir`; assert it anyway,
    // because this is the one write the agent can aim at the filesystem.
    if path.parent() != Some(dir.as_path()) {
        return Err(format!(
            "platform/write: refusing to write outside {}",
            dir.display()
        ));
    }
    if path.exists() && !overwrite {
        return Ok(json!({
            "ok": false,
            "written": false,
            "path": path.display().to_string(),
            "error": "already exists; pass `overwrite: true` to replace it",
            "validation": validation,
        }));
    }

    std::fs::write(&path, content.as_bytes())
        .map_err(|e| format!("platform/write: cannot write {}: {e}", path.display()))?;

    Ok(json!({
        "ok": true,
        "written": true,
        "path": path.display().to_string(),
        "bytes": content.len(),
        "validation": validation,
    }))
}

/// A board lives in the board store, a chip in the chip store; both respect
/// `$SPIRE_BOARD_DIR`/`$SPIRE_CHIP_DIR`, as the loader does.
fn store_for(kind: &str) -> PathBuf {
    if kind == "board" {
        Platform::default_board_dir()
    } else {
        Platform::default_chip_dir()
    }
}

/// `id` to `<id>.yaml`, refusing anything that is not a bare file stem.
///
/// This is the confinement: no separator and no `..` means the only path a write can name is a
/// direct child of the store, so an `id` read out of a webpage cannot aim the write elsewhere.
fn safe_filename(id: &str) -> Result<String, String> {
    let id = id.trim();
    let stem = id.strip_suffix(".yaml").unwrap_or(id);
    if stem.is_empty() {
        return Err("platform/write: `id` must not be empty".to_string());
    }
    if stem.contains('/') || stem.contains('\\') || stem.contains("..") {
        return Err(format!(
            "platform/write: `id` '{id}' must be a bare file stem (no separators or '..')"
        ));
    }
    if !stem
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err(format!(
            "platform/write: `id` '{id}' may contain only letters, digits, '-', '_' and '.'"
        ));
    }
    Ok(format!("{stem}.yaml"))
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

/// The guidance appended to the chat system prompt when the matched intent is `board/capture`.
///
/// The failure mode this exists for is **invented pins**: a plausible-looking GPIO table is worse
/// than an absent one, because it builds and then does not work. Every rule here is a way to make
/// the model stop at what a source actually says.
pub const BOARD_CAPTURE_GUIDANCE: &str = r#"## Board capture

You are capturing a **board** (and, when needed, the silicon it runs on) into Spire's catalogue.
The result is not documentation: an application design resolves against this board's `id`, so a
wrong pin or an unknown capability becomes a wrong build.

### Research first, in this order

1. The vendor's product/docs page — the pinout table and the part list.
2. The vendor's wiki or the board's BSP on GitHub — what the BSP actually configures.
3. The schematic PDF — the only authority for a net label. Use `process_spawn`/`terminal_execute`
   (`pdftotext`, or a small script) when `search/web_extract` cannot read it.
4. The ESP Component Registry (`registry/search`, `registry/component`) — the BSP's managed-component
   name and whether a driver already exists.

A fact stated by **one** source is a candidate, not a fact. A pin stated by two independent sources
(datasheet + BSP, or schematic + BSP) is a fact. When a pin is only readable from a schematic you
could not fully extract, write it and mark the line `# CONFIRM from <source>`.

### Write in this order

1. If the silicon is new, write `chips/<chip>.yaml` first: `id`, `name`, `os: esp-idf`, `family`,
   `architecture` (`cpu_family`, `cpu`, `endian`, `target_triple`), `library_hints`, and
   `capabilities:` — only what the **silicon** can do. Do not put board facts here.
2. Then write `boards/<id>.yaml`: `id` (kebab-case), `name`, `os: esp-idf`, `chip`, and, when the
   vendor publishes one, `bsp` in its **namespaced** form (`espressif/m5stack_core_s3`).
   Optionally `image`, then `realized`, `devices`, `pins`, `companions`, `library_hints`.

The split is strict: **chip facts on the chip, measured facts on the board.** A triple or a radio
belongs to the silicon; a GPIO, a strap, a part address and a bus belong to the board.

- `realized:` — what the board provides, by capability path, with the values written under it
  (`media.display: { interface: spi }`). A capability realized through a companion names it
  (`via: esp32c5`).
- `devices:` — the parts the board carries: `name: { roles: [<capability path>], part, bus, address }`.
  A part's name is what an application's `resources:` refers to, so name it as the design would.
- `pins:` — the wiring a driver needs, as a **bus vocabulary**: `led`, `button_boot`, `i2c_internal`,
  `sd`, `grove: { a: { i2c: [SDA, SCL] } }`. A Grove port written as a tree is addressed `grove.a`.
- `companions:` — silicon the board carries for a capability its host chip lacks.
- `library_hints:` — prose the implementation prompt reads: bus sharing, strapping pins, API traps.

### Honesty rules — these are not optional

- **Absence is omission.** If a source does not state a pin, do not write one. An absent pin is
  honest; an invented pin is a build that lies.
- Never restate a chip fact on the board, and never copy a pin table "for completeness".
- Never widen an `enum` value to something the vocabulary does not list — a refusal from
  `platform/validate` is the answer, not a reason to rename the capability.
- A capability or device role you cannot find in the vocabulary is a **typo** until proven
  otherwise. Use `platform/validate` and fix the spelling; do not invent a new name.
- Cite the source in a YAML comment (`# Source: ...`) when a fact is not obvious, and mark an
  unverified one `# CONFIRM from <source>`.

### The loop

1. `platform/validate { yaml: <chip YAML>, kind: "chip" }` → fix `refusals`/`schema_error` until `ok`.
2. `platform/write { kind: "chip", content: <chip YAML> }`.
3. `platform/validate { yaml: <board YAML>, kind: "board" }` → fix until `ok`.
4. `platform/write { kind: "board", content: <board YAML> }`.
5. `platforms/reload { board: "<id>" }` → read `profile`: every capability the board declares must
   be there, and `via` must be the right chip for each one.
6. If the profile is wrong, fix the YAML with `overwrite: true` and repeat from 5.

Do not report success until `platforms/reload` returns `ok` and the profile shows the capabilities
and `via` chips you intended. If a value is unverified, say which one and why.
"#;

/// The `board/capture` intent, shipped **in the binary** rather than read from a project's
/// `config/intents.json`.
///
/// Board authoring is foundation, not project data: opening a different project must not remove the
/// way to add a board. So this intent is seeded wherever the router looks — the shared knowledge
/// store in the app, the project graph in the CLI — and works with no config file on disk.
///
/// `handler` is deliberately empty: an empty handler is what makes the router answer
/// [`RouteResult::Chat`](crate::subsystems::planning::intent_router::RouteResult::Chat) while still
/// naming the intent, which is how the coordinator knows to append [`BOARD_CAPTURE_GUIDANCE`] to the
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The router only reaches the capture discipline through a *chat-shaped* intent, so the shape
    /// is the contract: an empty handler and patterns a person would actually type.
    #[test]
    fn the_board_capture_intent_is_chat_shaped() {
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

    fn valid_chip() -> String {
        "id: esp32test\nname: ESP32-Test\nos: esp-idf\nfamily: esp32\n\
         architecture:\n  cpu_family: xtensa\n  cpu: esp32test\n  endian: little\n  \
         target_triple: xtensa-esp32test-elf\n\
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
        assert_eq!(out["schema_error"], Value::Null);
    }

    /// A board infers its kind from the blocks it declares, so the agent does not have to repeat
    /// what the document already says.
    #[test]
    fn a_valid_board_is_inferred_from_its_blocks() {
        let out = validate_text(None, &valid_board());
        assert_eq!(out["ok"], json!(true), "{out}");
        assert_eq!(out["kind"], json!("board"));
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
    /// silently by the loader.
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

    /// The confinement is the file name: no separator and no `..` leaves only a direct child of
    /// the store.
    #[test]
    fn an_id_is_confined_to_a_bare_stem() {
        assert_eq!(
            safe_filename("m5stack-core-s3").unwrap(),
            "m5stack-core-s3.yaml"
        );
        assert_eq!(safe_filename("waveshare.yaml").unwrap(), "waveshare.yaml");
        for bad in ["../evil", "a/b", "a\\b", "..", "", "a b"] {
            assert!(safe_filename(bad).is_err(), "{bad:?} should be refused");
        }
    }

    /// `platform/write` is not a way around validation: refused content is not written, and the
    /// diagnostic comes back so the model can fix it.
    #[test]
    fn a_write_refuses_content_validation_would_refuse() {
        let yaml = valid_chip().replace("wifi:", "wiffi:");
        let out = write(&json!({
            "kind": "chip",
            "content": yaml,
        }))
        .unwrap();
        assert_eq!(out["ok"], json!(false), "{out}");
        assert_eq!(out["written"], json!(false));
        assert_eq!(out["validation"]["ok"], json!(false));
    }

    /// The write lands in the board store, refuses to clobber by default, and replaces with
    /// `overwrite: true`. `SPIRE_BOARD_DIR` scopes it, as it scopes the loader.
    #[test]
    fn a_write_lands_in_the_board_store_and_refuses_to_clobber() {
        let _lock = crate::PLATFORM_DIR_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let tmp = tempfile::tempdir().unwrap();
        let boards = tmp.path().join("boards");
        let previous = std::env::var("SPIRE_BOARD_DIR").ok();
        std::env::set_var("SPIRE_BOARD_DIR", &boards);

        let result = std::panic::catch_unwind(|| {
            let first = write(&json!({
                "kind": "board",
                "content": valid_board(),
            }))
            .unwrap();
            assert_eq!(first["ok"], json!(true), "{first}");
            assert_eq!(first["written"], json!(true));
            let path = boards.join("test-board.yaml");
            assert!(path.exists(), "the file was not written to the store");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), valid_board());

            let again = write(&json!({
                "kind": "board",
                "content": valid_board(),
            }))
            .unwrap();
            assert_eq!(again["ok"], json!(false), "{again}");
            assert_eq!(again["written"], json!(false));

            let replaced = write(&json!({
                "kind": "board",
                "content": valid_board(),
                "overwrite": true,
            }))
            .unwrap();
            assert_eq!(replaced["ok"], json!(true), "{replaced}");
        });

        match previous {
            Some(value) => std::env::set_var("SPIRE_BOARD_DIR", value),
            None => std::env::remove_var("SPIRE_BOARD_DIR"),
        }
        if let Err(panic) = result {
            std::panic::resume_unwind(panic);
        }
    }
}
