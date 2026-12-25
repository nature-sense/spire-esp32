// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! Platform registry — cross-compilation targets (rpi5, rock3c, a7s, …).
//!
//! A platform is a declarative description of one cross-compilation target: its
//! CPU architecture, toolchain, target sysroot, and (optionally) the board it
//! runs on. This module owns both the data types and the registry behavior:
//!
//! - YAML seed loading (`~/.spire/platforms/*.yaml`, `$SPIRE_PLATFORM_DIR` override)
//! - The MCP config for a platform's board (`device.mcp`)
//!
//! **The graph is the record; the YAML is a projection.** The catalogue on disk — the union of
//! `boards/`, `platforms/` and `chips/` under the application directory — is retired as the source
//! and kept as the seed/export form: an entry's whole content (its typed fields **and** its
//! capability `blocks`, plus the `provenance` of each fact) lives on its graph node and in that
//! node's version history (`crate::platform_history`). See
//! `docs/platform-graph-source-of-truth.md` for the phases and the invariants.
//!
//! [`Platform::load_registry`] answers from the **last catalogue the graph gave an async reader**
//! ([`Platform::publish_catalogue`]), which is what a synchronous lookup with no graph handle can
//! know; it falls back to the stores only while the graph has not answered for this process's store
//! list. The stores are the import fixture (`crate::actors::platform_codec::seed_platforms`) and the
//! export (`crate::platform_write`), never the record.
//! The generic MCP client stays in `spire-core` — this module just builds a
//! [`spire_core::mcp::client::McpServerConfig`] from it.
//!
//! These types live here rather than in `spire-core` because the platform
//! concept is Spire's own: cross-compilation targets, their registry and their
//! boards have no consumer outside this crate.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

// ============================================================================
// Platform definitions — cross-compilation targets (rpi5, rock3c, …)
// ============================================================================

/// A cross-compilation platform target (e.g. Raspberry Pi 5, Rock 3C).
///
/// The graph is the canonical store for these; the YAML files under
/// `~/.spire/platforms/*.yaml` are only the seed used on startup. Every
/// property is stored as an individual typed key on a `Platform` graph node
/// (never a JSON fragment).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Platform {
    /// Stable identifier, also the graph node name (e.g. "rpi5", "rock3c").
    pub id: String,
    pub name: String,
    /// Discriminator: "linux" today; "esp-idf", "rp2040", "none", … later.
    pub os: String,
    /// The target's architecture and triple.
    ///
    /// Optional on purpose: a **board** gets these from the `chip:` it declares, and
    /// restating them per board would be two sources for one fact — the drift this
    /// stage exists to remove. A chip carries it; a Linux SBC carries it too, being
    /// both board and target at once.
    #[serde(default)]
    pub architecture: PlatformArchitecture,
    /// The C cross-toolchain.
    ///
    /// Optional in the YAML on purpose: an ESP-IDF target's compilers come from the SDK's
    /// `export.sh` rather than from this file, and forcing a platform to carry dummy compilers
    /// would be a trap for the model filling the file in. Defaults to the `clang`/`llvm-*` set.
    /// A cross target that omits it is still gated by [`Platform::sysroot_ok`], so this adds
    /// permission, not risk.
    #[serde(default)]
    pub toolchain: PlatformToolchain,
    /// Target sysroot — the root file system of the target machine.
    ///
    /// Optional for the same reason, and *gated* rather than trusted: an empty or
    /// unpopulated root is refused for a cross-build by [`Platform::sysroot_ok`].
    #[serde(default)]
    pub sysroot: PlatformSysroot,
    /// Optional on-hardware access for this target: the board's MCP endpoint
    /// (the `spire-target-mcp` server) and where artifacts land on it. Absent
    /// for host-only targets, which have no board to talk to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<PlatformDevice>,
    /// Board **family** this variant belongs to (`esp32`, `rp2040`, …).
    ///
    /// Grouping only: it is what the platform list sections and what the wizard filters on,
    /// while the unit of *compilation* is always the **variant** — `esp32c6` ≠ `esp32` in
    /// exactly the way `rpi5` ≠ `rock3c`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub family: Option<String>,
    /// The **chip** this board carries (`esp32s3`, `rp2040`, `allwinner-a733`).
    ///
    /// Present on every board, bare-metal and Linux alike: naming the silicon is what
    /// makes an entry a board, and it selects that chip's build facts — the triple, the
    /// sysroot, the toolchain — none of which the board restates. The registry holds
    /// **boards**, never generic silicon: this is how a board says which silicon it is,
    /// rather than a chip-name table in code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chip: Option<String>,
    /// The board's BSP, as the platform's SDK names it (`bsp: m5stack_core_s3` in the board YAML).
    ///
    /// **Board-scoped** and the only abstraction layer a C++/ESP-IDF board declares: one chip
    /// serves several boards, while the BSP brings up *this* board's display, touch and power.
    /// Under ESP-IDF it is a managed component name (`espressif/m5stack_core_s3`), not a crate.
    /// Absent means the board is served by Spire's own generated backend, which keeps "we
    /// generate it" distinguishable from "someone else's".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bsp: Option<String>,
    /// A picture of **this board** — its filename beside the board YAML
    /// (`image: waveshare-esp32-p4-nano.png`) or an `http(s)` URL.
    ///
    /// Board-scoped like the BSP: one chip serves several boards, and each one looks different. A
    /// bare filename is resolved against the YAML's own directory when the catalogue is loaded, so
    /// the value that reaches the graph is one absolute path the UI can open. A missing file simply
    /// draws nothing — the generated pinout is always there as the fallback.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    /// Notes about this platform's SDKs, drivers and constraints, used to **focus** a generated
    /// implementation — one [`LibraryHint`] per statement, each carrying the origin it came from.
    ///
    /// Already present in the registry YAML (`library_hints:`) and already fed to the C++ HAL
    /// implementation prompt. Typed here because the other consumer needs it *from the platform*
    /// rather than from a second parse of the YAML: the create-project wizard shows it while a
    /// platform is chosen.
    ///
    /// **A record, not prose in a comment.** These are the statements a model reads *as
    /// authoritative* and no schema can falsify, so the origin rides on the hint itself
    /// ([`LibraryHint::source`], [`LibraryHint::confirmed`]) instead of on a `# Source:` comment the
    /// YAML parse dropped — which is what makes the rule in [`Self::validate_doc`] checkable. A
    /// block scalar is still read ([`LibraryHint::from_value`]) so a seed written before the hint
    /// carried an origin loads unchanged.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_library_hints"
    )]
    pub library_hints: Option<Vec<LibraryHint>>,
    /// **Structured provenance** for the facts this entry states — the record the `# Source:` /
    /// `# CONFIRM from` YAML comments used to carry, which the parse dropped.
    ///
    /// A map from a dotted fact path (`pins.i2c.sda`, `devices.display.address`,
    /// `realized.media.camera`) to where that fact came from and whether the origin is confirmed.
    /// Structured rather than a comment so it survives the graph round-trip and the version
    /// history: a comment cannot live on a node, and a fact whose origin is lost is an assertion a
    /// model reads as authoritative. A hint states its own origin on the record, so the paths here
    /// index the **capability blocks** only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provenance: Option<Provenance>,
    /// The **capability blocks** this entry declares — `capabilities`, `realized`, `pins`,
    /// `companions`, `devices` — as the raw trees they were written as.
    ///
    /// Carried on the model rather than re-read from the YAML on demand, so the whole entry
    /// persists as one graph node and one version record. Skipped by the YAML parse/serialize
    /// because a catalogue document keeps these at top level, not under a `blocks:` key;
    /// [`Self::to_catalogue_doc`] splices them back and [`Self::blocks_from_doc`] pulls them out.
    #[serde(skip)]
    pub blocks: Option<serde_json::Value>,
}

/// Where one fact in a catalogue entry came from (`provenance:` in the platform YAML).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProvenanceEntry {
    /// The origin — a URL, a datasheet page, a schematic reference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// Whether that origin is confirmed. `false` is an unverified assertion — the honest state a
    /// `# CONFIRM from` comment used to mark.
    #[serde(default)]
    pub confirmed: bool,
}

/// A platform's structured provenance: dotted fact paths → the origin recorded for each.
///
/// `BTreeMap` so iteration and rendering are ordered, which keeps a rendered entry's bytes (and so
/// its history fingerprint and line diff) stable.
pub type Provenance = std::collections::BTreeMap<String, ProvenanceEntry>;

/// One statement of a platform's `library_hints:` — prose the implementation prompt reads **as
/// authoritative**, with the origin it came from riding on the same record.
///
/// The origin used to be a `# Source:` / `# CONFIRM from` YAML comment, which the parse dropped and
/// no reader could check. A record is the same discipline the block facts keep in
/// [`Platform::provenance`] — `confirmed: true` needs a `source` ([`Platform::validate_doc`]
/// refuses one without) — and it cannot be renumbered out from under its statement the way an index
/// into a block scalar can.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LibraryHint {
    /// The prose itself — bus sharing, a strapping pin, an API trap.
    pub text: String,
    /// Where it came from: a URL, a datasheet page, a schematic reference. `None` is an assertion
    /// with no origin stated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// Whether that origin is confirmed. `false` beside a `source` is the honest "confirm from
    /// this" state a `# CONFIRM from` comment used to mark, and is reported rather than refused.
    #[serde(default)]
    pub confirmed: bool,
}

/// The two spellings `library_hints:` is written in.
///
/// `Records` is what this crate writes — the hint and its origin are one value. `Prose` is the
/// block scalar the seeds on disk were written in before a hint carried an origin
/// (`library_hints: |-` with one statement per line); it is still read so an existing seed loads,
/// and it states what it always stated: one hint per non-empty line, no origin recorded. Rendering
/// always writes the records, so a seed converts the first time the entry is exported.
#[derive(Deserialize)]
#[serde(untagged)]
enum HintSpellings {
    Records(Vec<LibraryHint>),
    Prose(String),
}

impl LibraryHint {
    /// The hints a catalogue value states, in either spelling — `None` when the value is neither
    /// (a list of bare strings, a mapping, a number).
    ///
    /// Used by the YAML parse (through [`deserialize_library_hints`]) and by the graph codec, so a
    /// node written before the hint was a record reads back exactly as the file it came from does.
    pub fn from_value(value: &serde_json::Value) -> Option<Vec<LibraryHint>> {
        match serde_json::from_value::<HintSpellings>(value.clone()).ok()? {
            HintSpellings::Records(records) => Some(records),
            HintSpellings::Prose(prose) => Some(Self::from_prose(&prose)),
        }
    }

    /// A prose block scalar read as one hint per non-empty line.
    ///
    /// The line is kept **as written** (trimmed of surrounding whitespace, bullet included): it is
    /// the author's prose, and rewriting it would be the second interpretation of the same text
    /// that the record form exists to avoid.
    fn from_prose(prose: &str) -> Vec<LibraryHint> {
        prose
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(|line| LibraryHint {
                text: line.to_string(),
                source: None,
                confirmed: false,
            })
            .collect()
    }

    /// The `library_hints:` refusals a document earns, labelled by index.
    ///
    /// Two rules over the records: a hint states text, and a hint marked `confirmed` names the
    /// origin it was confirmed from.
    pub(crate) fn refusals(hints: &[LibraryHint]) -> Vec<String> {
        let mut out = Vec::new();
        for (i, hint) in hints.iter().enumerate() {
            if hint.text.trim().is_empty() {
                out.push(format!("library_hints[{i}]: states no text"));
            }
            if hint.confirmed && hint.source.as_deref().unwrap_or("").trim().is_empty() {
                out.push(format!(
                    "library_hints[{i}]: is marked `confirmed` but names no `source` — a \
                     confirmation has to say what it was confirmed from"
                ));
            }
        }
        out
    }
}

/// Read `library_hints:` as either spelling, refusing a value that is neither.
///
/// A malformed hint is a *schema error* rather than a silently dropped hint: prose a model reads as
/// authoritative is the last thing that should vanish without a word.
fn deserialize_library_hints<'de, D>(deserializer: D) -> Result<Option<Vec<LibraryHint>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::de::Error as _;
    let raw: Option<serde_json::Value> = Option::deserialize(deserializer)?;
    match raw {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(value) => LibraryHint::from_value(&value).map(Some).ok_or_else(|| {
            D::Error::custom(
                "library_hints: expected a list of `{ text, source?, confirmed }` records or a \
                 prose block",
            )
        }),
    }
}

/// How Spire reaches a board to run things on it (`device:` in the platform
/// YAML). Every part is optional, so a platform declares only what it has.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlatformDevice {
    /// MCP endpoint served by the board.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp: Option<PlatformDeviceMcp>,
    /// Where build artifacts (e.g. test binaries) are deployed on the board.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deploy: Option<PlatformDeploy>,
}

impl PlatformDevice {
    /// True when this device declares a usable MCP endpoint.
    pub fn has_mcp(&self) -> bool {
        self.mcp
            .as_ref()
            .map(|mcp| !mcp.url.trim().is_empty())
            .unwrap_or(false)
    }
}

/// The board's MCP endpoint (`device.mcp`) — a `spire-target-mcp` server.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlatformDeviceMcp {
    /// Streamable HTTP URL, e.g. `http://rpi5.local:8737/mcp`.
    pub url: String,
    /// Optional bearer token, sent as `Authorization: Bearer <token>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
}

/// Where artifacts are deployed on the board (`device.deploy`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlatformDeploy {
    /// Destination directory on the board, e.g. `/home/pi/ai-traps`.
    pub dest: String,
}

/// CPU architecture of the target platform.
///
/// `Default` because it is optional on a `Platform`: a board gets its triple from the
/// chip it declares, so a board entry states none.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlatformArchitecture {
    /// Meson cpu_family: arm | aarch64 | x86_64 …
    pub cpu_family: String,
    /// Meson cpu: armv8 | armv8-a …
    pub cpu: String,
    pub endian: String,
    /// clang/gcc triple, e.g. aarch64-linux-gnu.
    pub target_triple: String,
    /// Optional -march= value (e.g. "armv8.2-a+crc"); appended to c/cpp/link.
    #[serde(default)]
    pub march: Option<String>,
}

/// Toolchain binaries and extra flags for the target.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlatformToolchain {
    pub c: String,
    pub cpp: String,
    pub ar: String,
    pub strip: String,
    /// Optional linker (ld) — when present enables -fuse-ld=lld and [binaries] ld.
    #[serde(default)]
    pub ld: Option<String>,
    #[serde(default)]
    pub pkgconfig: Option<String>,
    /// Verbatim extra C compiler flags (${SYSROOT} is substituted).
    #[serde(default)]
    pub c_args_extra: Vec<String>,
    /// Verbatim extra C++ compiler flags (${SYSROOT} is substituted).
    #[serde(default)]
    pub cpp_args_extra: Vec<String>,
    /// Verbatim extra linker flags (${SYSROOT} is substituted).
    #[serde(default)]
    pub linker_args_extra: Vec<String>,
    #[serde(default)]
    pub needs_exe_wrapper: bool,
}

impl Default for PlatformToolchain {
    fn default() -> Self {
        Self {
            c: "clang".into(),
            cpp: "clang++".into(),
            ar: "llvm-ar".into(),
            strip: "llvm-strip".into(),
            ld: None,
            pkgconfig: None,
            c_args_extra: Vec::new(),
            cpp_args_extra: Vec::new(),
            linker_args_extra: Vec::new(),
            needs_exe_wrapper: false,
        }
    }
}

/// Target sysroot — the root file system of the target machine used for
/// cross-linking headers/libraries.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct PlatformSysroot {
    pub root: String,
    #[serde(default)]
    pub lib_dirs: Vec<String>,
    #[serde(default)]
    pub include_dirs: Vec<String>,
    #[serde(default)]
    pub pkg_config_libdir: Vec<String>,
}

/// Whether a registry entry names a **board** or a **chip**.
///
/// The two are not interchangeable, and the discriminator is the `chip:` declaration: a
/// board names the silicon it carries (`rpi5` → `broadcom-bcm2712`, `m5stack-core-s3` →
/// `esp32s3`), and a chip is what is left — silicon that names no board, and that no
/// picker should offer. Showing the two as one flat list is what used to make the
/// platforms screen read as a mixture of two different kinds of thing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlatformKind {
    Board,
    Chip,
}

// ============================================================================
// Catalogue schema — one rule set, shared by the loader and `platform/validate`
// ============================================================================

/// The one runtime this tree builds: ESP-IDF.
///
/// A chip (silicon naming no board) says only this; the retired bare-metal spellings (`esp-hal`,
/// `rp2040`) have no module here and are not chips this catalogue can describe.
const ESP_IDF_OS: &str = "esp-idf";

/// The top-level fields a **target** — a chip, an SoC or a standalone cross-target, anything that
/// declares no board — may carry: what the silicon is and what compiles for it.
///
/// A target owns its own build facts, because it *is* the target: `build_facts` reads
/// `architecture`, `toolchain` and `sysroot` off the chip, so refusing them here would refuse the
/// very fields the chip exists to hold — an Allwinner or Broadcom SoC states its cross-toolchain,
/// and an ESP-IDF chip may too. What is refused is a **board's**: the blocks that say what a
/// carrier makes of the silicon (`chip`, `bsp`, `realized`, `devices`, `pins`, `companions`).
///
/// `capabilities` is the silicon's own; the block's names are checked against the vocabulary
/// separately (by the capture tool), not here.
const TARGET_FIELDS: [&str; 11] = [
    "id",
    "name",
    "os",
    "family",
    "architecture",
    "toolchain",
    "sysroot",
    "device",
    "capabilities",
    "library_hints",
    "provenance",
];

/// The top-level fields a **board** may carry: what it makes of its silicon.
///
/// Deliberately without `architecture`, `toolchain`, `sysroot` or `capabilities`: those are the
/// chip's, and a board resolves them through `chip:`. A board whose `os` is not `esp-idf` is also
/// its own target (a Linux SBC) and adds the three build-fact blocks — see [`EntryShape`].
const BOARD_FIELDS: [&str; 14] = [
    "id",
    "name",
    "os",
    "family",
    "chip",
    "bsp",
    "image",
    "device",
    "realized",
    "devices",
    "pins",
    "companions",
    "library_hints",
    "provenance",
];

/// Fields a board may state that a chip may never carry — the drift that once let a `bsp:` land on
/// silicon. It is the board *blocks* only: the build facts (`architecture`, `toolchain`,
/// `sysroot`) are the chip's own and stay allowed on it.
const BOARD_ONLY_FIELDS: [&str; 7] = [
    "chip",
    "bsp",
    "image",
    "realized",
    "devices",
    "pins",
    "companions",
];

/// Which schema a catalogue document is held to, read from the document itself.
///
/// Derived rather than passed in, so the loader and `platform/validate` cannot disagree: a
/// document's `os` and whether it declares a board decide the rules, not which store it was found
/// in or what a caller guessed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EntryShape {
    /// No board declaration — the entry is **its own target**: an ESP-IDF chip, a Linux SoC, or a
    /// standalone cross-target. All three own their build facts, so they share one field set; what
    /// differs is only whether the ESP-IDF value rules (`cpu_family`, `target_triple`) apply,
    /// which is `os: esp-idf`'s promise and is read from `os` in `validate_doc`.
    Target,
    /// `os: esp-idf`, a board declaration (`chip:` or a board block) — a board that defers its
    /// build facts to its chip.
    EspIdfBoard,
    /// Any other `os`, a board declaration — a Linux SBC, which is board *and* target.
    Board,
}

impl EntryShape {
    fn of(doc: &serde_json::Value) -> Self {
        let esp_idf = doc.get("os").and_then(|os| os.as_str()) == Some(ESP_IDF_OS);
        let board_shaped = doc.get("chip").is_some()
            || ["realized", "devices", "pins", "companions"]
                .iter()
                .any(|key| doc.get(*key).is_some());
        match (esp_idf, board_shaped) {
            (true, true) => EntryShape::EspIdfBoard,
            (false, true) => EntryShape::Board,
            (_, false) => EntryShape::Target,
        }
    }

    /// What a message calls this shape. A target is silicon when it names the ESP-IDF runtime or
    /// states `capabilities` (the chip-only block) — the same `os` question the value rules ask —
    /// and a standalone platform otherwise.
    fn label(doc: &serde_json::Value) -> &'static str {
        let esp_idf = doc.get("os").and_then(|os| os.as_str()) == Some(ESP_IDF_OS);
        match Self::of(doc) {
            EntryShape::Target if esp_idf || doc.get("capabilities").is_some() => "a chip",
            EntryShape::Target => "a platform",
            EntryShape::EspIdfBoard | EntryShape::Board => "a board",
        }
    }
}

/// The riscv ESP chip's `target_triple` in the **rustc** spelling, keyed by `architecture.cpu`.
///
/// The vendor gcc is one toolchain for the whole riscv family (`riscv32-esp-elf`), so it carries no
/// chip; rustc's spelling carries the ISA and thereby the chip (`imc` for the C3, `imac` for the
/// C5/C6, `imafc` for the P4 and the S3-1). A chip with no row is held to the *format*
/// ([`esp_idf_triple_refusal`]), so adding one that follows it needs no edit here.
fn canonical_riscv_rust_triple(cpu: &str) -> Option<&'static str> {
    match cpu {
        "esp32c3" => Some("riscv32imc-esp-espidf"),
        "esp32c5" | "esp32c6" => Some("riscv32imac-esp-espidf"),
        "esp32p4" | "esp32s31" => Some("riscv32imafc-esp-espidf"),
        _ => None,
    }
}

/// The refusal for a chip `target_triple` that is not this chip's under ESP-IDF, or `None` when it
/// is.
///
/// **Two spellings are true of the same chip and both are in the catalogue**: the vendor gcc's,
/// which the toolchain binaries are named for (`xtensa-esp32s3-elf`, and the family-wide
/// `riscv32-esp-elf`), and rustc's (`xtensa-esp32s3-espidf`, `riscv32imc-esp-espidf`) — the field is
/// documented as "the triple the compiler is invoked with", and both compilers are invoked for this
/// silicon. Either is accepted. What is refused is a triple naming **another chip or another
/// world** — `esp32`'s on an `esp32s3`, or a bare-metal `thumbv6m-none-eabi` — which is what a
/// copy-paste produces and which no build here can use.
fn esp_idf_triple_refusal(cpu: &str, cpu_family: &str, triple: &str) -> Option<String> {
    if cpu.is_empty() {
        return None;
    }
    match cpu_family {
        // The xtensa gcc is named for the chip, so both spellings pin it.
        "xtensa" => {
            let gcc = format!("xtensa-{cpu}-elf");
            let rustc = format!("xtensa-{cpu}-espidf");
            (triple != gcc && triple != rustc).then(|| {
                format!(
                    "`target_triple` is `{triple}`; `{cpu}` under ESP-IDF builds with `{gcc}` \
                     (the vendor gcc) or `{rustc}` (rustc)"
                )
            })
        }
        "riscv" => {
            const GCC: &str = "riscv32-esp-elf";
            let rustc = canonical_riscv_rust_triple(cpu);
            let is_rustc = match rustc {
                Some(expected) => triple == expected,
                None => {
                    triple.starts_with("riscv32")
                        && triple.ends_with("-esp-espidf")
                        && triple.len() > "riscv32".len() + "-esp-espidf".len()
                }
            };
            (triple != GCC && !is_rustc).then(|| match rustc {
                Some(expected) => format!(
                    "`target_triple` is `{triple}`; `{cpu}` under ESP-IDF builds with `{GCC}` \
                     (the vendor gcc) or `{expected}` (rustc)"
                ),
                None => format!(
                    "`target_triple` is `{triple}`; an ESP-IDF riscv chip builds with `{GCC}` \
                     (the vendor gcc) or `riscv32<isa>-esp-espidf` (rustc)"
                ),
            })
        }
        _ => None,
    }
}

/// The catalogue the graph last answered, keyed by the store list it is about.
///
/// [`Platform::load_registry`] and [`Platform::from_registry`] are synchronous and hold no graph
/// handle, so what they can answer is the last catalogue the graph gave an async caller. It is kept
/// here **under the stores it was read for**: [`Platform::stores`] is the environment's answer, so
/// a snapshot published for one catalogue cannot answer a lookup about another. That is what keeps
/// two tests that scope `SPIRE_PLATFORM_DIR` differently from reading each other's seeds, and what
/// makes a snapshot left over from another catalogue a *miss* — a file read — rather than a wrong
/// entry.
static CATALOGUE_SNAPSHOTS: Mutex<BTreeMap<Vec<PathBuf>, Vec<Platform>>> =
    Mutex::new(BTreeMap::new());

impl Platform {
    /// True for a board a firmware project targets; false for a host or a Linux cross-target.
    ///
    /// Keyed on `os` rather than a new field, because `os` is what the *build* already keys on:
    /// an ESP-IDF build is not a C cross-compile, and a second taxonomy could only disagree with
    /// the first. It is what the create-project wizard filters on to offer embedded platforms.
    ///
    /// **ESP-IDF is the one embedded runtime this tree builds.** The bare-metal `esp-hal` and
    /// `rp2040` spellings were retired with the Rust HAL; keeping them here would offer a project
    /// type no module can build, which is worse than not offering it at all.
    pub fn is_embedded(&self) -> bool {
        self.os == "esp-idf"
    }

    /// The build facts for a chip id, from the chip store.
    ///
    /// `None` when the chip is unknown, which is a **refusal, not a default**: a board
    /// naming a chip nobody has described cannot be built, and inventing a triple is
    /// how you build for the wrong silicon.
    pub fn chip_facts(id: &str) -> Option<Platform> {
        Self::chip_facts_in(Self::default_chip_dir(), id)
    }

    /// [`Self::chip_facts`] against an explicit directory, so the lookup is testable
    /// without the process-global `SPIRE_CHIP_DIR`.
    pub fn chip_facts_in(dir: impl AsRef<Path>, id: &str) -> Option<Platform> {
        Self::load_directory(dir)
            .ok()?
            .into_iter()
            .find(|chip| chip.id == id)
    }

    /// Which kind of thing this entry names — the axis the platforms list groups by.
    ///
    /// **A board declares the chip it carries; a chip is what is left.** That is the whole rule,
    /// and the store split is what made it exact: every board in the catalogue now names a
    /// `chip:`, so the rule needs no second clause and `is_embedded` takes no part in it.
    ///
    /// It used to *be* the rule — the inverse of [`Self::is_embedded`], "deliberately the only
    /// one" — and this doc said the split would turn it into a declared field with only this
    /// method changing. It did, twice: once when the bare-metal boards began naming their
    /// silicon, and again now the Linux SBCs name their SoCs. A Linux SoC entry is a chip and is
    /// not bare-metal, which is what finally retired the `is_embedded` clause.
    ///
    /// `embedded` remains a separate axis — "can a firmware project target this" — and is no
    /// longer consulted here.
    pub fn kind(&self) -> PlatformKind {
        if self.chip.is_some() {
            PlatformKind::Board
        } else {
            PlatformKind::Chip
        }
    }

    /// The chip this entry is for: the one it declares, or — for an entry that still
    /// names silicon rather than a board — its own id, so a chip-structured seed keeps
    /// resolving while the store converts.
    pub fn chip_id(&self) -> &str {
        self.chip.as_deref().unwrap_or(&self.id)
    }

    /// The facts this entry is **built** with: its own, or the chip's it declares.
    ///
    /// A board names its chip and states no triple, sysroot, toolchain or Rust target — those
    /// are the chip's build facts, and this is what resolves them, the same way `add_bsp`
    /// resolves the vendor HAL from the same link. The board keeps its identity (`id`, `name`,
    /// its own hints), so a message about the build still names the board, while the facts a
    /// compiler needs are the chip's — which is the whole point of naming the chip rather than
    /// restating it on every board that carries it.
    ///
    /// A chip resolves to itself, and so does a Linux SBC that states its own config: neither
    /// declares a `chip:` to defer to. A board whose chip nobody has described also resolves to
    /// itself — with the empty facts it states — because inventing a triple is how you build for
    /// the wrong silicon, and an empty triple fails loudly where a guess would not.
    pub fn build_facts(&self) -> Platform {
        if self.chip.is_none() {
            return self.clone();
        }
        let Some(chip) = Self::chip_facts(self.chip_id()) else {
            return self.clone();
        };
        self.adopting(&chip)
    }

    /// This entry with `chip`'s build facts — the one place the resolution is written.
    ///
    /// Read by both doors: [`Self::build_facts`] (the chip from the store) and
    /// [`Self::from_catalogue`] (the chip from the catalogue). The board keeps its identity — `id`,
    /// `name`, its own hints — and takes only what a compiler needs.
    fn adopting(&self, chip: &Platform) -> Platform {
        Platform {
            architecture: chip.architecture.clone(),
            toolchain: chip.toolchain.clone(),
            sysroot: chip.sysroot.clone(),
            ..self.clone()
        }
    }

    /// The five top-level blocks a catalogue document carries that are not typed fields — the
    /// capability trees a build does not read but the graph must keep.
    const BLOCK_KEYS: [&'static str; 5] =
        ["capabilities", "realized", "pins", "companions", "devices"];

    /// Pull the raw capability blocks out of a catalogue document, when it declares any.
    ///
    /// The inverse of the splice [`Self::to_catalogue_doc`] does: the same five keys, kept as the
    /// trees they were written as. An entry that declares none answers `None` — "declares nothing"
    /// stays distinguishable from "declares something empty".
    pub fn blocks_from_doc(doc: &serde_json::Value) -> Option<serde_json::Value> {
        let obj = doc.as_object()?;
        let mut out = serde_json::Map::new();
        for key in Self::BLOCK_KEYS {
            if let Some(block) = obj.get(key) {
                out.insert(key.to_string(), block.clone());
            }
        }
        (!out.is_empty()).then(|| serde_json::Value::Object(out))
    }

    /// The catalogue document this entry renders to: the typed fields with its capability blocks
    /// spliced back at top level, as an author writes the YAML.
    ///
    /// **A build-fact block the entry does not state is left out.** The model always holds
    /// `architecture`, `toolchain` and `sysroot` (empty or defaulted), so rendering them for a board
    /// would produce a document no author wrote and [`Self::validate_doc`] refuses — an ESP-IDF
    /// board's build facts are its chip's and must not be restated. A block that is exactly its
    /// default is therefore dropped, and one that differs is a fact the entry states (a Linux SBC,
    /// a target of its own, a chip) and stays.
    pub fn to_catalogue_doc(&self) -> serde_json::Value {
        let mut doc = serde_json::to_value(self).unwrap_or(serde_json::Value::Null);
        if let Some(obj) = doc.as_object_mut() {
            for (key, default) in [
                (
                    "architecture",
                    serde_json::to_value(PlatformArchitecture::default()),
                ),
                (
                    "toolchain",
                    serde_json::to_value(PlatformToolchain::default()),
                ),
                ("sysroot", serde_json::to_value(PlatformSysroot::default())),
            ] {
                // Compare through the serialized form: the blocks are not `PartialEq`, and the
                // document is what a reader sees, so "the same document" is the same value.
                if let Ok(default) = default {
                    if obj.get(key) == Some(&default) {
                        obj.remove(key);
                    }
                }
            }
            if let Some(blocks) = self.blocks.as_ref().and_then(|b| b.as_object()) {
                for (key, value) in blocks {
                    obj.insert(key.clone(), value.clone());
                }
            }
        }
        doc
    }

    /// The entry rendered as its canonical catalogue YAML — the form the version history stores and
    /// diffs, so a diff reads like a diff of the file an author would have edited.
    pub fn render_catalogue_yaml(&self) -> String {
        serde_yaml::to_string(&self.to_catalogue_doc()).unwrap_or_default()
    }

    /// Parse a catalogue YAML document into a `Platform`, carrying its capability blocks — the
    /// inverse of [`Self::render_catalogue_yaml`], and the parse a graph or history read uses.
    pub fn parse_catalogue_yaml(yaml: &str) -> Result<Platform> {
        let doc: serde_json::Value =
            serde_yaml::from_str(yaml).context("failed to parse platform YAML")?;
        let mut platform: Platform =
            serde_yaml::from_str(yaml).context("failed to parse platform YAML")?;
        if platform.blocks.is_none() {
            platform.blocks = Self::blocks_from_doc(&doc);
        }
        Ok(platform)
    }

    /// Load a platform definition from a YAML file.
    ///
    /// The document is held to the catalogue schema ([`Self::validate_doc`]) **before** the typed
    /// parse: an unknown field, a board field on a chip, or a triple naming another chip is an
    /// error naming the file and every problem, not an entry silently shaped by whatever the parser
    /// ignored. An invalid entry fails the load — and therefore startup — so a catalogue that
    /// cannot be trusted cannot present itself as "no boards".
    pub fn load(path: impl AsRef<Path>) -> Result<Platform> {
        let path = path.as_ref();
        let raw = fs::read_to_string(path)
            .with_context(|| format!("failed to read platform YAML: {}", path.display()))?;
        let doc: serde_json::Value = serde_yaml::from_str(&raw)
            .with_context(|| format!("failed to parse platform YAML: {}", path.display()))?;
        let refusals = Self::validate_doc(&doc);
        if !refusals.is_empty() {
            anyhow::bail!(
                "{} is not a valid catalogue entry: {}",
                path.display(),
                refusals.join("; ")
            );
        }
        let mut platform: Platform = serde_yaml::from_str(&raw)
            .with_context(|| format!("failed to parse platform YAML: {}", path.display()))?;
        // A picture named as a bare filename is relative to the YAML that named it. Resolve it here,
        // once, so every reader (the graph, `platforms/config`, Swift) gets one absolute path and no
        // consumer has to know where the catalogue lives. An http(s) URL is left alone.
        if let Some(image) = platform.image.as_deref() {
            let remote = image.starts_with("http://") || image.starts_with("https://");
            if !remote && !Path::new(image).is_absolute() {
                if let Some(dir) = path.parent() {
                    platform.image = Some(dir.join(image).to_string_lossy().into_owned());
                }
            }
        }
        Ok(platform)
    }

    /// Load every platform definition from a directory of `.yaml` files.
    ///
    /// **An invalid entry fails the whole load.** A file that does not parse or does not satisfy
    /// [`Self::validate_doc`] used to be skipped with a warning, which read exactly like "no such
    /// board": the entry vanished and nothing said why. Now its error — naming the file and the
    /// field — is the load's answer, so the startup phase (and the app's seed) can refuse instead
    /// of serving half a catalogue. An *empty* directory is still an empty list, not an error.
    pub fn load_directory(dir: impl AsRef<Path>) -> Result<Vec<Platform>> {
        let dir = dir.as_ref();
        let mut out = Vec::new();
        let mut entries = fs::read_dir(dir)
            .with_context(|| format!("failed to read platform dir: {}", dir.display()))?
            .collect::<Result<Vec<_>, _>>()
            .context("read_dir iterator failed")?;
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let path = entry.path();
            let is_yaml = path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e == "yaml" || e == "yml")
                .unwrap_or(false);
            if !is_yaml {
                continue;
            }
            out.push(Platform::load(&path)?);
        }
        Ok(out)
    }

    /// Check one catalogue document against the schema and return **every** refusal it earns.
    ///
    /// This is the single rule set the loader ([`Self::load`]) and the `platform/validate` tool
    /// both apply, so a document the tool calls valid is one the loader accepts — and a capture
    /// that drifts cannot pass the tool and then be quietly ignored on the next start.
    ///
    /// The shape is read from the document, not from a caller's hint, because the two questions
    /// "is this a board?" and "may it restate build facts?" have different answers for a Linux
    /// SBC (board *and* target) and an ESP-IDF board (board only):
    ///
    /// - no board declaration — the entry is **its own target**: a chip (ESP-IDF silicon, or an
    ///   SoC under another `os`), or a standalone cross-target. It owns its build facts —
    ///   `architecture`, `toolchain`, `sysroot` — and `capabilities` (the chip-only block), so it
    ///   carries all of them; a board's blocks (`chip`, `bsp`, `realized`, `devices`, `pins`,
    ///   `companions`) are refused on it. Under `os: esp-idf` its `endian`, `cpu_family` and
    ///   `target_triple` are also held to what ESP-IDF builds with — either spelling of the triple
    ///   (the vendor gcc's or rustc's), as long as it names this chip.
    /// - `esp-idf` with a board declaration — an **ESP-IDF board**: it names its chip and makes
    ///   things available in `realized`, and must not restate the chip's `architecture`,
    ///   `toolchain`, `sysroot` or `capabilities`.
    /// - any other `os` with a board declaration — a **board** that is also a target (a Linux
    ///   SBC): it may carry the build facts, because there is no chip entry behind them.
    ///
    /// The capability **vocabulary** is not checked here; the capture tool checks the names it
    /// resolves against the overlay-backed vocabulary, and the seeder records an unknown name as
    /// unknown rather than refusing the entry.
    pub fn validate_doc(doc: &serde_json::Value) -> Vec<String> {
        use serde_json::Value;
        let mut refusals: Vec<String> = Vec::new();
        let Some(map) = doc.as_object() else {
            return vec!["the document is not a YAML mapping".to_string()];
        };

        let shape = EntryShape::of(doc);
        let esp_idf = doc.get("os").and_then(|os| os.as_str()) == Some(ESP_IDF_OS);
        let allowed: Vec<&str> = match shape {
            EntryShape::Target => TARGET_FIELDS.to_vec(),
            EntryShape::EspIdfBoard => BOARD_FIELDS.to_vec(),
            EntryShape::Board => BOARD_FIELDS
                .iter()
                .copied()
                .chain(["architecture", "toolchain", "sysroot"])
                .collect(),
        };
        let label = EntryShape::label(doc);

        for key in map.keys().map(String::as_str) {
            if allowed.contains(&key) {
                continue;
            }
            let refusal = match shape {
                EntryShape::Target if BOARD_ONLY_FIELDS.contains(&key) => {
                    format!("`{key}` belongs to a board; a chip is silicon and must not carry it")
                }
                EntryShape::EspIdfBoard | EntryShape::Board if key == "capabilities" => {
                    "`capabilities` belongs to a chip; a board declares what it makes available \
                     in `realized`"
                        .to_string()
                }
                EntryShape::EspIdfBoard
                    if matches!(key, "architecture" | "toolchain" | "sysroot") =>
                {
                    format!(
                        "`{key}` is the chip's build fact; an ESP-IDF board resolves it through \
                         `chip:` and must not restate it"
                    )
                }
                _ => format!(
                    "unknown field `{key}` on {label}; allowed: {}",
                    allowed.join(", ")
                ),
            };
            refusals.push(refusal);
        }

        let architecture = doc.get("architecture");
        let arch_str = |field: &str| -> Option<&str> {
            architecture
                .and_then(|arch| arch.get(field))
                .and_then(Value::as_str)
        };
        if let Some(endian) = arch_str("endian") {
            if !matches!(endian, "little" | "big") {
                refusals.push(format!(
                    "`endian` is `{endian}`; a target's is `little` or `big`"
                ));
            }
        }
        if shape == EntryShape::Target && esp_idf {
            let cpu_family = arch_str("cpu_family");
            if let Some(cpu_family) = cpu_family {
                if !matches!(cpu_family, "xtensa" | "riscv") {
                    refusals.push(format!(
                        "`cpu_family` is `{cpu_family}`; an ESP-IDF chip's is `xtensa` or `riscv`"
                    ));
                }
            }
            if let Some(triple) = arch_str("target_triple") {
                if let Some(refusal) = esp_idf_triple_refusal(
                    arch_str("cpu").unwrap_or(""),
                    cpu_family.unwrap_or(""),
                    triple,
                ) {
                    refusals.push(refusal);
                }
            }
        }

        // The provenance rule, applied by the loader and by `platform/validate` alike: a fact
        // marked confirmed names the origin it was confirmed from.
        refusals.extend(Self::provenance_refusals(doc));

        refusals.sort();
        refusals.dedup();
        refusals
    }

    /// The provenance refusals a catalogue document earns.
    ///
    /// **A fact marked confirmed must name its origin.** `confirmed: true` with no `source` is a
    /// claim no reader can trace and no source can be checked against — the one thing the record
    /// exists to make impossible. `source` present with `confirmed: false` is the honest
    /// "confirm from this" state and is *not* refused; `platform/validate` reports those as
    /// `unconfirmed` instead, because a fact whose origin is still to be confirmed is a state to
    /// see, not an error to fix.
    ///
    /// Two anachronisms are refused by name, so a seed written against the old convention is told
    /// what replaced it rather than quietly kept: a `provenance:` key under `library_hints.` (a hint
    /// carries its own `source`/`confirmed` now) and a `provenance:` value that is not a mapping.
    fn provenance_refusals(doc: &serde_json::Value) -> Vec<String> {
        let mut refusals = Vec::new();
        if let Some(provenance) = doc.get("provenance") {
            let Some(entries) = provenance.as_object() else {
                refusals.push("`provenance` must be a mapping of fact path to origin".to_string());
                return refusals;
            };
            for (path, entry) in entries {
                if path.starts_with("library_hints") {
                    refusals.push(format!(
                        "provenance `{path}`: a hint states its own `source` and `confirmed` — put \
                         them on the `library_hints:` record and drop this entry"
                    ));
                    continue;
                }
                let Some(entry) = entry.as_object() else {
                    refusals.push(format!(
                        "provenance `{path}` must be a mapping with `source` and `confirmed`"
                    ));
                    continue;
                };
                let confirmed = entry.get("confirmed").and_then(|v| v.as_bool()) == Some(true);
                let sourced = entry
                    .get("source")
                    .and_then(|v| v.as_str())
                    .is_some_and(|s| !s.trim().is_empty());
                if confirmed && !sourced {
                    refusals.push(format!(
                        "provenance `{path}` is marked `confirmed` but names no `source` — a \
                         confirmation has to say what it was confirmed from"
                    ));
                }
            }
        }
        if let Some(hints) = doc.get("library_hints") {
            if let Some(hints) = LibraryHint::from_value(hints) {
                refusals.extend(LibraryHint::refusals(&hints));
            }
        }
        refusals
    }

    /// Every fact whose origin is stated but **not** confirmed, as the paths a person reads:
    /// `pins.i2c.sda`, `library_hints[2]`.
    ///
    /// Reported by `platform/validate` beside `refusals`, never as one: an unconfirmed fact is an
    /// honest state, and refusing it would push a capture towards inventing a confirmation.
    pub fn unconfirmed_facts(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .provenance
            .iter()
            .flatten()
            .filter(|(_, entry)| !entry.confirmed && entry.source.is_some())
            .map(|(path, _)| path.clone())
            .collect();
        for (i, hint) in self.library_hints.iter().flatten().enumerate() {
            if !hint.confirmed && hint.source.is_some() {
                out.push(format!("library_hints[{i}]"));
            }
        }
        out.sort();
        out
    }

    /// True/OK when no cross-compilation is needed (empty sysroot root = native
    /// host platform) OR the configured `sysroot.root` exists on disk as a
    /// populated target root (contains `usr/`). Used to fail fast in
    /// Meson/Cargo cross-build setup instead of emitting `--sysroot=<missing>`
    /// and letting the tool fail late with a confusing error.
    pub fn sysroot_ok(&self) -> (bool, String) {
        let root = self.sysroot.root.trim();
        if root.is_empty() {
            // Host / non-linux platform: no cross sysroot required.
            return (true, String::new());
        }
        let p = Path::new(root);
        if !p.is_dir() {
            return (false, format!("sysroot root is not a directory: {root}"));
        }
        if !p.join("usr").is_dir() {
            return (
                false,
                format!(
                    "sysroot at {root} is not populated (missing {}/usr)",
                    p.display()
                ),
            );
        }
        (true, String::new())
    }

    /// Discover the **board** directory: `$SPIRE_BOARD_DIR` or, by default, `boards/`
    /// **beside the platform store**.
    ///
    /// The three stores are one catalogue's three answers — what do I have, what does its
    /// silicon need, what can I pick — so wherever `$SPIRE_PLATFORM_DIR` points them, the
    /// rest follow. Without that, scoping the platform store in a fixture (or a CI
    /// container) would scope one and reach into the developer's home directory for the
    /// other two, which is a green test that means nothing.
    pub fn default_board_dir() -> PathBuf {
        if let Ok(dir) = std::env::var("SPIRE_BOARD_DIR") {
            if !dir.trim().is_empty() {
                return PathBuf::from(dir);
            }
        }
        Self::store_beside_platform_store("boards")
    }

    /// `name/`, sitting beside the platform store — the structure `~/.spire/<app>/{platforms,
    /// chips,boards}` already has.
    fn store_beside_platform_store(name: &str) -> PathBuf {
        Self::default_platform_dir()
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(name)
    }

    /// Every board in the board store.
    ///
    /// Returns the `Result` rather than swallowing it: an *empty* store (not yet
    /// seeded) and a store that *failed* to read are different answers, and only the
    /// caller can decide what a missing catalogue means.
    pub fn load_boards() -> Result<Vec<Platform>> {
        Self::load_boards_in(Self::default_board_dir())
    }

    /// [`Self::load_boards`] against an explicit directory, so the store is testable
    /// without the process-global `SPIRE_BOARD_DIR`.
    pub fn load_boards_in(dir: impl AsRef<Path>) -> Result<Vec<Platform>> {
        Self::load_directory(dir)
    }

    /// Discover the **chip-facts** directory: `$SPIRE_CHIP_DIR` or `chips/` beside the
    /// platform store.
    ///
    /// A board declares `chip:`; this is where that id's build facts live — the stock
    /// triple, the vendor HAL, the flash tool. Separate from the board list because a
    /// chip is not a thing a picker offers: it is what a board *is*.
    pub fn default_chip_dir() -> PathBuf {
        if let Ok(dir) = std::env::var("SPIRE_CHIP_DIR") {
            if !dir.trim().is_empty() {
                return PathBuf::from(dir);
            }
        }
        Self::store_beside_platform_store("chips")
    }

    /// Discover the seed platform directory: `$SPIRE_PLATFORM_DIR` (for
    /// tests/CI/containers) or the application-scoped
    /// `~/.spire/<app>/platforms`.
    ///
    /// The scope is the same one `spire-core::config` uses, so one application's
    /// board catalogue cannot surface in another's.
    pub fn default_platform_dir() -> PathBuf {
        if let Ok(dir) = std::env::var("SPIRE_PLATFORM_DIR") {
            if !dir.trim().is_empty() {
                return PathBuf::from(dir);
            }
        }
        spire_core::config::config_dir().join("platforms")
    }

    /// Load a single platform by id from the catalogue.
    ///
    /// The catalogue is whatever [`Self::load_registry`] answers: the graph's last answer for this
    /// process's stores, or the stores themselves while the graph has not answered. Resolving is
    /// [`Self::from_catalogue`], so a board is compiled with the build facts of the chip **in that
    /// same catalogue** — one derivation, read once.
    pub fn from_registry(id: &str) -> Option<Platform> {
        Self::from_catalogue(id, &Self::load_registry().ok()?)
    }

    /// Resolve `id` against a catalogue passed in — the pure half of
    /// [`Self::from_registry`], and what makes the selection testable without touching a
    /// process-global or the filesystem.
    ///
    /// Returned **resolved**: whoever asked for an id wants to build with it, and a
    /// board's build facts are its chip's. The listing reads the catalogue raw — that is
    /// a different question ("what is there") from this one ("what do I compile this
    /// with"). An id the catalogue does not hold is `None`, never a guess.
    ///
    /// The chip is looked up **in `catalogue`**, not in the chip store: a catalogue resolves against
    /// itself. [`Self::build_facts`] is the same rule for an entry handed its own way, and it reads
    /// the store — a second source a catalogue read must not reach for, and one that answers `None`
    /// for a chip that lives only in the graph (a captured chip has an export, but the record is the
    /// node). A board whose chip the catalogue does not hold keeps its own facts, which is what
    /// `build_facts` does for a chip nobody has described.
    pub fn from_catalogue(id: &str, catalogue: &[Platform]) -> Option<Platform> {
        let entry = catalogue.iter().find(|p| p.id == id)?;
        let chip = entry
            .chip
            .as_deref()
            .and_then(|chip_id| catalogue.iter().find(|p| p.id == chip_id));
        Some(match chip {
            Some(chip) => entry.adopting(chip),
            None => entry.clone(),
        })
    }

    /// The three stores, in resolution order — the most specific thing an id can name first.
    ///
    /// A board says what you have, a chip says what its silicon needs, and `platforms/` holds
    /// the entries that predate the split. Order is precedence: see [`Self::load_registry`].
    pub fn stores() -> [PathBuf; 3] {
        [
            Self::default_board_dir(),
            Self::default_platform_dir(),
            Self::default_chip_dir(),
        ]
    }

    /// Publish the catalogue the graph just answered, for the stores this process is scoped to.
    ///
    /// The publishing points are the ones that hold a graph and have an answer from it: the seed
    /// ([`crate::actors::platform_codec::seed_platforms`], which is also `platforms/reload`), every
    /// write ([`crate::platform_write::publish`]) and the listing (`platforms/list`). Each hands
    /// over the catalogue **the graph** answered — never one derived from the files, or the
    /// snapshot would be the second source this migration removes.
    pub fn publish_catalogue(catalogue: Vec<Platform>) {
        let mut snapshots = Self::catalogue_snapshots();
        snapshots.insert(Self::stores().to_vec(), catalogue);
    }

    /// The last catalogue the graph answered for `stores`, or `None` when it has not answered for
    /// exactly these stores.
    ///
    /// `None` is a miss, not an empty catalogue: the caller reads the files instead, which is the
    /// pre-graph answer and still right for a process whose graph has not been read yet.
    pub fn catalogue_snapshot_in(stores: &[PathBuf]) -> Option<Vec<Platform>> {
        Self::catalogue_snapshots().get(stores).cloned()
    }

    /// The snapshot map, with a poisoned lock treated as "whatever was published": a test that
    /// panicked mid-publish must not take the catalogue down for the rest of the process.
    fn catalogue_snapshots() -> std::sync::MutexGuard<'static, BTreeMap<Vec<PathBuf>, Vec<Platform>>>
    {
        CATALOGUE_SNAPSHOTS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Every entry the catalogue holds — the boards, the Linux SBCs and the chips — as one
    /// list, **deduplicated by id**.
    ///
    /// One catalogue, two answers: what can I pick (`boards/`), and what is its silicon
    /// (`chips/`) — plus the legacy `platforms/`, normally absent now, which held the
    /// entries the split distributed. Every reader wants
    /// the same list, so the union lives here rather than in each of them — deduplicated,
    /// because an entry half-moved between two stores must resolve once, not twice, or a
    /// listing shows it twice and a build resolves it ambiguously. Precedence is
    /// [`Self::stores`]' order, so the board store's copy of an id wins.
    ///
    /// A store that is **absent** contributes nothing — `boards/` and `chips/` only exist once
    /// there is something in them — while a store that is present and unreadable is an error
    /// rather than an empty list. That is the distinction [`Self::load_boards`] draws, and it
    /// matters: "I have no chips" and "I could not read my chips" are different answers.
    ///
    /// **The graph's answer wins over the files.** When the graph has answered for these stores
    /// ([`Self::publish_catalogue`]), that answer *is* the catalogue and no file is read: the files
    /// are the seed and the export, and reading them behind the record is what the migration
    /// removes. A process whose graph has not answered yet falls back to
    /// [`Self::load_registry_in`], which is the import reader and reads only files.
    pub fn load_registry() -> Result<Vec<Platform>> {
        let stores = Self::stores();
        if let Some(catalogue) = Self::catalogue_snapshot_in(&stores) {
            return Ok(catalogue);
        }
        Self::load_registry_in(&stores)
    }

    /// [`Self::load_registry`] against a store list the caller has **already derived**.
    ///
    /// `Self::stores` is the environment's answer — `$SPIRE_BOARD_DIR`, `$SPIRE_PLATFORM_DIR`,
    /// `$SPIRE_CHIP_DIR`, the first and last falling back to the platform store's sibling — so
    /// asking is a read of a process-global and two reads are not one answer. A caller that looks
    /// an entry up here and then reads its capability blocks (`platform_seed_payload`) has already
    /// asked once; asking again can be answered by a different list, and an entry the lookup
    /// *found* then seeds with **no capability blocks at all** — capabilities silently gone from
    /// the graph. One derivation, handed to both reads, is what keeps the entry and its blocks the
    /// same file: the same rule `capability_blocks_in` draws for the blocks.
    pub fn load_registry_in(stores: &[PathBuf]) -> Result<Vec<Platform>> {
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        for dir in stores {
            if !dir.is_dir() {
                continue;
            }
            for platform in Self::load_directory(dir)? {
                if seen.insert(platform.id.clone()) {
                    out.push(platform);
                }
            }
        }
        Ok(out)
    }

    /// Graph/MCP name of this platform's device server, e.g. `device-rpi5`.
    ///
    /// One stable name per platform keeps the MCP server list (and the tools it
    /// contributes) greppable. Platforms with no device endpoint have no name.
    pub fn device_server_name(&self) -> Option<String> {
        self.device
            .as_ref()?
            .has_mcp()
            .then(|| format!("device-{}", self.id))
    }

    /// MCP client config for this platform's board, when it declares one.
    ///
    /// `autostart: false` on purpose. Boards are frequently powered off, and the
    /// MCP client's `ConnectAll` blocks for up to 15s per unreachable server —
    /// so an absent board must never stall startup. The host registers the
    /// server cheaply and connects it deliberately instead (project open spawns
    /// a bounded background connect; see the coordinator's `device/` handlers).
    pub fn device_mcp_config(&self) -> Option<spire_core::mcp::client::McpServerConfig> {
        let mcp = self.device.as_ref()?.mcp.as_ref()?;
        let url = mcp.url.trim();
        if url.is_empty() {
            return None;
        }

        let mut headers = std::collections::HashMap::new();
        if let Some(token) = mcp
            .token
            .as_deref()
            .map(str::trim)
            .filter(|token| !token.is_empty())
        {
            headers.insert("Authorization".to_string(), format!("Bearer {token}"));
        }

        Some(spire_core::mcp::client::McpServerConfig {
            name: self.device_server_name()?,
            transport: spire_core::mcp::client::TransportConfig::Http {
                url: url.to_string(),
                headers,
            },
            autostart: false,
            build_type: None,
        })
    }

    /// Every registered platform that declares a device MCP endpoint
    /// (`device.mcp.url`), in registry order.
    pub fn device_platforms() -> Vec<Platform> {
        Self::device_platforms_in(Self::default_platform_dir())
    }

    /// Every platform in `dir` that declares a device MCP endpoint.
    pub fn device_platforms_in(dir: impl AsRef<Path>) -> Vec<Platform> {
        match Self::load_directory(dir) {
            Ok(platforms) => platforms
                .into_iter()
                .filter(|platform| platform.device_server_name().is_some())
                .collect(),
            Err(e) => {
                // An invalid entry fails the whole directory, and this caller returns a `Vec`:
                // log it rather than let the failure present as "no devices".
                tracing::error!("device_platforms: {e}");
                Vec::new()
            }
        }
    }
}

impl From<&Platform> for PlatformToolchain {
    fn from(p: &Platform) -> Self {
        p.toolchain.clone()
    }
}

/// Set `SPIRE_PLATFORM_DIR` for a test and restore it on drop.
///
/// The variable is process-global, so a test using this must hold
/// [`crate::PLATFORM_DIR_TEST_LOCK`] for its whole body; the guard only owns the value, which is
/// the part that is easy to forget to restore. A hermetic platform registry is how a test can
/// name a family the machine does not have (an rp2040 today) without depending on the user's
/// `~/.spire/platforms`.
#[cfg(test)]
pub(crate) struct PlatformDirGuard {
    previous: Option<String>,
}

#[cfg(test)]
impl PlatformDirGuard {
    pub(crate) fn set(dir: impl AsRef<Path>) -> Self {
        let previous = std::env::var("SPIRE_PLATFORM_DIR").ok();
        std::env::set_var("SPIRE_PLATFORM_DIR", dir.as_ref());
        Self { previous }
    }
}

#[cfg(test)]
impl Drop for PlatformDirGuard {
    fn drop(&mut self) {
        match &self.previous {
            Some(prev) => std::env::set_var("SPIRE_PLATFORM_DIR", prev),
            None => std::env::remove_var("SPIRE_PLATFORM_DIR"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn write_yaml(dir: &Path, name: &str, content: &str) {
        fs::create_dir_all(dir).unwrap();
        let mut f = fs::File::create(dir.join(name)).unwrap();
        f.write_all(content.as_bytes()).unwrap();
    }

    /// A **complete** platform YAML. `load_directory` refuses an invalid file and fails the
    /// whole load, so a fixture with a field its shape forbids no longer vanishes with a
    /// warning — it fails every test that loads the directory, which is what makes the
    /// schema drift visible here instead of as "no such board" at runtime.
    fn platform_yaml(id: &str, name: &str) -> String {
        format!(
            "id: {id}\nname: {name}\nos: linux\n\
             architecture:\n  cpu_family: aarch64\n  cpu: armv8-a\n  endian: little\n  \
             target_triple: aarch64-linux-gnu\n\
             toolchain:\n  c: clang\n  cpp: clang++\n  ar: ar\n  strip: strip\n  ld: ld.lld\n  \
             pkgconfig: pkg-config\n\
             sysroot:\n  root: /tmp/sysroot/{id}\n"
        )
    }

    /// The grouping axis: a Linux SBC entry **is** its board, a bare-metal entry
    /// names the processor. Kept here rather than re-derived in the client, so the
    /// screen and the wizard cannot disagree about which is which.
    #[test]
    fn kind_separates_linux_boards_from_bare_metal_chips() {
        let tmp = tempfile::tempdir().unwrap();
        // The Linux entry is a board because it **names its chip**, not because its `os` is
        // linux — now that the SBCs name their SoCs, `os` no longer decides this at all.
        write_yaml(
            tmp.path(),
            "rpi5.yaml",
            &format!("{}chip: broadcom-bcm2712\n", platform_yaml("rpi5", "Pi 5")),
        );
        write_yaml(
            tmp.path(),
            "esp32c3.yaml",
            &platform_yaml("esp32c3", "ESP32-C3").replace("os: linux", "os: esp-hal"),
        );
        let by_id: std::collections::HashMap<String, Platform> =
            Platform::load_directory(tmp.path())
                .unwrap()
                .into_iter()
                .map(|p| (p.id.clone(), p))
                .collect();
        assert_eq!(by_id.len(), 2, "both fixtures must load");

        assert_eq!(by_id["rpi5"].kind(), PlatformKind::Board);
        assert_eq!(by_id["esp32c3"].kind(), PlatformKind::Chip);
    }

    /// A board is **built** with its chip's facts — that is what naming the chip buys. It keeps
    /// its own identity, so a message about a build still names the board; and a chip nobody has
    /// described is not filled in with a guess.
    #[test]
    fn a_board_is_built_with_its_chips_facts() {
        let _lock = crate::PLATFORM_DIR_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let tmp = tempfile::tempdir().unwrap();
        let (platforms, chips, boards) = (
            tmp.path().join("platforms"),
            tmp.path().join("chips"),
            tmp.path().join("boards"),
        );
        for dir in [&platforms, &chips, &boards] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let _env = crate::platform::PlatformDirGuard::set(&platforms);

        write_yaml(
            &chips,
            "esp32s3.yaml",
            "id: esp32s3\nname: ESP32-S3\nos: esp-idf\narchitecture:\n  cpu_family: xtensa\n  \
             cpu: esp32s3\n  endian: little\n  target_triple: xtensa-esp32s3-espidf\n",
        );
        write_yaml(
            &boards,
            "m5stack-core-s3.yaml",
            "id: m5stack-core-s3\nname: M5Stack Core S3\nos: esp-idf\nchip: esp32s3\n",
        );

        let board = Platform::load_boards_in(&boards).unwrap().pop().unwrap();
        assert!(
            board.architecture.target_triple.is_empty(),
            "the board states no triple of its own"
        );

        let built = board.build_facts();
        assert_eq!(built.id, "m5stack-core-s3", "the board keeps its name");
        assert_eq!(
            built.chip.as_deref(),
            Some("esp32s3"),
            "and still says which chip it carries"
        );
        assert_eq!(
            built.architecture.target_triple, "xtensa-esp32s3-espidf",
            "and is compiled with its chip's triple"
        );

        // Nothing to defer to: a chip is its own build facts.
        let chip = Platform::chip_facts_in(&chips, "esp32s3").unwrap();
        assert_eq!(
            chip.build_facts().architecture.target_triple,
            "xtensa-esp32s3-espidf"
        );

        // A chip nobody has described leaves the board's own (empty) facts alone: loudly empty
        // beats quietly wrong.
        write_yaml(
            &boards,
            "mystery.yaml",
            "id: mystery\nname: Mystery\nos: esp-idf\nchip: nobody-described-this\n",
        );
        let mystery = Platform::load_boards_in(&boards)
            .unwrap()
            .into_iter()
            .find(|p| p.id == "mystery")
            .unwrap();
        assert!(
            mystery.build_facts().architecture.target_triple.is_empty(),
            "an unknown chip is a refusal, not a guessed triple"
        );
    }

    /// A board can be authored **without** `architecture`: its chip supplies the
    /// triple, so restating it per board would be two sources for one fact. This is
    /// the exact structure the store conversion writes.
    #[test]
    fn a_board_entry_need_not_restate_its_chips_architecture() {
        let tmp = tempfile::tempdir().unwrap();
        write_yaml(
            tmp.path(),
            "m5stack-core-s3.yaml",
            "id: m5stack-core-s3\nname: M5Stack Core S3\nos: esp-hal\nchip: esp32s3\n\
             library_hints: the board's own facts, not the silicon's\n",
        );

        let boards = Platform::load_boards_in(tmp.path()).expect("the store reads");
        assert_eq!(boards.len(), 1, "a board with no architecture still loads");
        assert_eq!(boards[0].chip_id(), "esp32s3");
        assert!(
            boards[0].architecture.target_triple.is_empty(),
            "the board states no triple; its chip does"
        );
    }

    /// The stores move together: scoping the platform store must scope the chips and
    /// boards with it, or a fixture scopes one store and reaches into a developer's home
    /// directory for the others — a green test that would mean nothing.
    #[test]
    fn the_other_stores_sit_beside_the_platform_store() {
        let _lock = crate::PLATFORM_DIR_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let tmp = tempfile::tempdir().unwrap();
        let platforms = tmp.path().join("platforms");
        std::fs::create_dir_all(&platforms).unwrap();
        let _env = crate::platform::PlatformDirGuard::set(&platforms);

        assert_eq!(Platform::default_chip_dir(), tmp.path().join("chips"));
        assert_eq!(Platform::default_board_dir(), tmp.path().join("boards"));
    }

    /// The registry is the **union** of the three stores, deduplicated by id: a chip resolves
    /// though no board names it, a board resolves though it is not a build target, and an id
    /// present in two stores — which is what a half-finished move looks like — resolves once.
    #[test]
    fn the_registry_is_the_union_of_the_stores() {
        let tmp = tempfile::tempdir().unwrap();
        let (platforms, chips, boards) = (
            tmp.path().join("platforms"),
            tmp.path().join("chips"),
            tmp.path().join("boards"),
        );
        for dir in [&platforms, &chips, &boards] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let _lock = crate::PLATFORM_DIR_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let _env = crate::platform::PlatformDirGuard::set(&platforms);

        write_yaml(
            &platforms,
            "rpi5.yaml",
            "id: rpi5\nname: Raspberry Pi 5\nos: linux\n",
        );
        write_yaml(
            &chips,
            "esp32s3.yaml",
            "id: esp32s3\nname: ESP32-S3\nos: esp-idf\n",
        );
        write_yaml(
            &boards,
            "m5stack-core-s3.yaml",
            "id: m5stack-core-s3\nname: M5Stack Core S3\nos: esp-idf\nchip: esp32s3\n",
        );
        // Half-moved: the same id in a later store must not add a second entry, and must not
        // shadow the earlier one either.
        write_yaml(
            &chips,
            "rpi5.yaml",
            "id: rpi5\nname: a stale copy\nos: linux\n",
        );

        let registry = Platform::load_registry().expect("the union reads");
        let ids: Vec<&str> = registry.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["m5stack-core-s3", "rpi5", "esp32s3"],
            "boards, then platforms, then chips — each id once"
        );
        let rpi5 = registry.iter().find(|p| p.id == "rpi5").expect("rpi5");
        assert_eq!(rpi5.name, "Raspberry Pi 5", "the earlier store's copy wins");

        let board = Platform::from_registry("m5stack-core-s3").expect("the board resolves");
        assert_eq!(
            board.chip_id(),
            "esp32s3",
            "and carries the chip it declares"
        );
    }

    /// The board store reads boards that declare their chip — which is the whole
    /// conversion, expressed in one fixture.
    #[test]
    fn the_board_store_reads_boards_that_declare_their_chip() {
        let tmp = tempfile::tempdir().unwrap();
        write_yaml(
            tmp.path(),
            "m5stack-core-s3.yaml",
            &platform_yaml("m5stack-core-s3", "M5Stack Core S3")
                .replace("os: linux", "os: esp-hal\nchip: esp32s3"),
        );

        let boards = Platform::load_boards_in(tmp.path()).expect("the store reads");
        assert_eq!(boards.len(), 1);
        assert_eq!(boards[0].chip_id(), "esp32s3");
    }

    /// A board's `chip:` resolves to that chip's facts, and an unknown chip is a
    ///**refusal** rather than a guess.
    ///
    /// `chip_facts_in` takes the store explicitly, so this needs no `SPIRE_CHIP_DIR`
    /// guard and cannot leak into a parallel test.
    #[test]
    fn a_chips_facts_resolve_by_id_and_an_unknown_chip_is_none() {
        let tmp = tempfile::tempdir().unwrap();
        write_yaml(
            tmp.path(),
            "esp32s3.yaml",
            "id: esp32s3\nname: ESP32-S3\nos: esp-idf\nfamily: esp32\narchitecture:\n  \
             cpu_family: xtensa\n  cpu: esp32s3\n  endian: little\n  \
             target_triple: xtensa-esp32s3-espidf\n",
        );

        let facts = Platform::chip_facts_in(tmp.path(), "esp32s3").expect("the chip resolves");
        assert_eq!(facts.id, "esp32s3");
        assert!(facts.is_embedded(), "an ESP-IDF chip is embedded");
        assert_eq!(facts.chip_id(), "esp32s3", "a chip resolves to itself");
        assert!(
            Platform::chip_facts_in(tmp.path(), "esp32c9").is_none(),
            "an unknown chip is a refusal, not a guessed triple"
        );
    }

    /// A board declares the chip it carries, and the declaration is what resolves.
    ///
    /// The fallback to the entry's own id is what lets the store convert one entry at
    /// a time: a chip-structured seed (`esp32c3`, no `chip:`) keeps resolving to itself
    /// until its board names it.
    #[test]
    fn a_board_declares_the_chip_it_carries() {
        let tmp = tempfile::tempdir().unwrap();
        write_yaml(
            tmp.path(),
            "m5stack-core-s3.yaml",
            &platform_yaml("m5stack-core-s3", "M5Stack Core S3")
                .replace("os: linux", "os: esp-hal\nchip: esp32s3"),
        );
        write_yaml(
            tmp.path(),
            "esp32c3.yaml",
            &platform_yaml("esp32c3", "ESP32-C3"),
        );
        let all = Platform::load_directory(tmp.path()).unwrap();
        let board = all.iter().find(|p| p.id == "m5stack-core-s3").unwrap();
        let chip_entry = all.iter().find(|p| p.id == "esp32c3").unwrap();

        assert_eq!(board.chip_id(), "esp32s3", "the declaration wins");
        assert_eq!(
            chip_entry.chip_id(),
            "esp32c3",
            "an entry that names silicon resolves to itself"
        );
    }

    /// `from_catalogue` resolves against the slice it is given and nothing else: an id the
    /// catalogue does not hold is `None`, never a fallback to another source.
    ///
    /// The catalogue is a parameter rather than a process-global on purpose — a test could
    /// not otherwise exercise the lookup without racing the filesystem.
    #[test]
    fn from_catalogue_resolves_against_the_given_slice_only() {
        let tmp = tempfile::tempdir().unwrap();
        write_yaml(
            tmp.path(),
            "graph-only.yaml",
            &platform_yaml("graph-only", "From the graph"),
        );
        let catalogue = Platform::load_directory(tmp.path()).unwrap();
        assert_eq!(catalogue.len(), 1, "the fixture must load as one platform");

        assert_eq!(
            Platform::from_catalogue("graph-only", &catalogue).map(|p| p.name),
            Some("From the graph".to_string())
        );
        assert!(
            Platform::from_catalogue("rpi5", &catalogue).is_none(),
            "a catalogue resolves only what it holds"
        );
    }

    /// `from_registry` reads the catalogue stores — the one source there is.
    #[test]
    fn from_registry_reads_the_catalogue_stores() {
        let _lock = crate::PLATFORM_DIR_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let tmp = tempfile::tempdir().unwrap();
        write_yaml(tmp.path(), "rpi5.yaml", &platform_yaml("rpi5", "Rasp Pi"));
        let _guard = crate::platform::PlatformDirGuard::set(tmp.path());

        assert_eq!(
            Platform::from_registry("rpi5").map(|p| p.name),
            Some("Rasp Pi".to_string())
        );
    }

    /// The catalogue the graph answered is what the synchronous lookup reads — and a board's build
    /// facts come from the chip **in that catalogue**, so the lookup needs no file at all.
    ///
    /// The exports are deleted before the lookup: a snapshot that still reached for the chip store
    /// would answer with the board's own (empty) facts, which is exactly the second source this
    /// removes.
    #[test]
    fn a_published_catalogue_answers_the_synchronous_lookup_without_a_file() {
        let _lock = crate::PLATFORM_DIR_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let tmp = tempfile::tempdir().unwrap();
        let (platforms, chips, boards) = (
            tmp.path().join("platforms"),
            tmp.path().join("chips"),
            tmp.path().join("boards"),
        );
        let _env = crate::platform::PlatformDirGuard::set(&platforms);
        write_yaml(
            &chips,
            "esp32s3.yaml",
            "id: esp32s3\nname: ESP32-S3\nos: esp-idf\narchitecture:\n  cpu_family: xtensa\n  \
             cpu: esp32s3\n  endian: little\n  target_triple: xtensa-esp32s3-espidf\n",
        );
        write_yaml(
            &boards,
            "m5stack-core-s3.yaml",
            "id: m5stack-core-s3\nname: M5Stack Core S3\nos: esp-idf\nchip: esp32s3\n",
        );

        // Before the graph has answered, the lookup reads the stores — the import fixture.
        let catalogue = Platform::load_registry().expect("the stores read");
        assert_eq!(catalogue.len(), 2, "the fixture is one board and its chip");

        // Then the graph answers, and the answer is what a synchronous lookup gets.
        Platform::publish_catalogue(catalogue);
        std::fs::remove_dir_all(&boards).unwrap();
        std::fs::remove_dir_all(&chips).unwrap();

        let board = Platform::from_registry("m5stack-core-s3")
            .expect("the graph's board resolves with its exports gone");
        assert_eq!(
            board.architecture.target_triple, "xtensa-esp32s3-espidf",
            "the chip's facts came from the catalogue, not the chip store"
        );
        assert_eq!(
            board.name, "M5Stack Core S3",
            "and the board keeps its name"
        );
        assert_eq!(
            Platform::load_registry().expect("the graph answers").len(),
            2,
            "the listing is the snapshot, not the deleted files"
        );
    }

    /// A snapshot answers only for the store list it was published under: two catalogues in one
    /// process never answer each other's lookups, and a store list nobody published for reads its
    /// files.
    #[test]
    fn a_catalogue_published_for_one_store_list_does_not_answer_another() {
        let _lock = crate::PLATFORM_DIR_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();

        {
            let _env = crate::platform::PlatformDirGuard::set(first.path().join("platforms"));
            write_yaml(
                &first.path().join("boards"),
                "first-board.yaml",
                "id: first-board\nname: First\nos: esp-idf\nchip: first-chip\n",
            );
            Platform::publish_catalogue(Platform::load_registry().expect("the stores read"));
        }

        let _env = crate::platform::PlatformDirGuard::set(second.path().join("platforms"));
        write_yaml(
            &second.path().join("boards"),
            "second-board.yaml",
            "id: second-board\nname: Second\nos: esp-idf\nchip: second-chip\n",
        );
        assert!(
            Platform::from_registry("first-board").is_none(),
            "the first catalogue's snapshot does not answer for the second store list"
        );
        assert_eq!(
            Platform::from_registry("second-board").map(|p| p.name),
            Some("Second".to_string()),
            "the second store list has no snapshot, so its files answer"
        );
    }

    /// `load_registry_in` reads only the store list it is handed — the environment is not consulted
    /// again, which is what lets a lookup and its blocks come from one derivation.
    #[test]
    fn load_registry_in_reads_only_the_list_handed_in() {
        let tmp = tempfile::tempdir().unwrap();
        write_yaml(tmp.path(), "rpi5.yaml", &platform_yaml("rpi5", "Rasp Pi"));

        let listing =
            Platform::load_registry_in(&[tmp.path().to_path_buf()]).expect("the list reads");
        assert_eq!(
            listing.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
            vec!["rpi5"],
            "the handed list is the source"
        );
        assert!(
            Platform::load_registry_in(&[])
                .expect("an empty list reads")
                .is_empty(),
            "an empty list names no store, so the environment is not read"
        );
    }

    #[test]
    fn load_cubie_a7s_platform_from_user_registry() {
        // The real user-level seed (write by the platform tooling). Kept as a
        // smoke test so an invalid a7s.yaml fails loudly at test time.
        let path = std::path::Path::new(std::env::var("HOME").unwrap_or_default().as_str())
            .join(".spire")
            .join("platforms")
            .join("a7s.yaml");
        if !path.exists() {
            eprintln!("skipping: {} not present", path.display());
            return;
        }
        let p = Platform::load(&path).expect("a7s platform YAML must parse");
        assert_eq!(p.id, "a7s");
        assert_eq!(p.name, "Cubie A7S");
        assert_eq!(p.os, "linux");
        assert_eq!(p.architecture.cpu_family, "aarch64");
        assert_eq!(p.architecture.target_triple, "aarch64-linux-gnu");
        assert_eq!(p.architecture.march.as_deref(), Some("armv8.2-a+crc"));
        // The linker path is machine-specific (Homebrew vs cross-toolchain);
        // only assert that a linker is declared.
        assert!(p.toolchain.ld.is_some(), "a7s must declare a linker");
        // The sysroot path is machine-specific ("sysroots/a7s" or
        // "/opt/cross/sysroot/cubie-a7s"); assert it references the platform.
        assert!(p.sysroot.root.contains("a7s"), "sysroot must reference a7s");
    }

    #[test]
    fn load_rock3c_platform_from_yaml() {
        let tmp = tempfile::tempdir().unwrap();
        write_yaml(
            tmp.path(),
            "rock3c.yaml",
            r#"
id: rock3c
name: Rock 3C
os: linux
architecture:
  cpu_family: aarch64
  cpu: armv8-a
  endian: little
  target_triple: aarch64-linux-gnu
  march: armv8.2-a+crc
toolchain:
  c: clang
  cpp: clang++
  ar: /opt/homebrew/opt/llvm/bin/llvm-ar
  strip: /opt/homebrew/opt/llvm/bin/llvm-strip
  ld: /opt/homebrew/bin/ld.lld
  pkgconfig: /Users/steve/naturesense/ai-traps/tools/native/sysroots/rock3c/bin/aarch64-pkg-config
sysroot:
  root: /Users/steve/naturesense/ai-traps/tools/native/sysroots/rock3c
  lib_dirs:
    - ${SYSROOT}/usr/lib/aarch64-linux-gnu
  pkg_config_libdir:
    - ${SYSROOT}/usr/lib/aarch64-linux-gnu/pkgconfig
    - ${SYSROOT}/usr/share/pkgconfig
"#,
        );

        let p = Platform::load(tmp.path().join("rock3c.yaml")).unwrap();
        assert_eq!(p.id, "rock3c");
        assert_eq!(p.os, "linux");
        assert_eq!(p.architecture.target_triple, "aarch64-linux-gnu");
        assert_eq!(p.architecture.march.as_deref(), Some("armv8.2-a+crc"));
        assert_eq!(p.toolchain.ld.as_deref(), Some("/opt/homebrew/bin/ld.lld"));
        assert_eq!(
            p.sysroot.lib_dirs,
            vec!["${SYSROOT}/usr/lib/aarch64-linux-gnu".to_string()]
        );
    }

    /// "Is this an embedded platform" is what the create-project wizard filters on, so it must
    /// answer for the one embedded runtime this tree builds and must not claim a Linux
    /// cross-target — nor the retired bare-metal spellings, which no module here can build.
    #[test]
    fn is_embedded_is_esp_idf_only() {
        let tmp = tempfile::tempdir().unwrap();
        write_yaml(
            tmp.path(),
            "esp32c6.yaml",
            "id: esp32c6\nname: ESP32-C6\nos: esp-idf\narchitecture:\n  cpu_family: riscv\n  \
             cpu: esp32c6\n  endian: little\n  target_triple: riscv32imac-esp-espidf\n",
        );
        write_yaml(
            tmp.path(),
            "rp2040.yaml",
            "id: rp2040\nname: RP2040\nos: rp2040\narchitecture:\n  cpu_family: arm\n  \
             cpu: cortex-m0plus\n  endian: little\n  target_triple: thumbv6m-none-eabi\n",
        );
        write_yaml(
            tmp.path(),
            "esp32c3.yaml",
            "id: esp32c3\nname: ESP32-C3\nos: esp-hal\narchitecture:\n  cpu_family: riscv\n  \
             cpu: esp32c3\n  endian: little\n  target_triple: riscv32imc-unknown-none-elf\n",
        );
        write_yaml(
            tmp.path(),
            "rpi5.yaml",
            "id: rpi5\nname: Raspberry Pi 5\nos: linux\narchitecture:\n  cpu_family: aarch64\n  \
             cpu: armv8-a\n  endian: little\n  target_triple: aarch64-linux-gnu\n",
        );

        let embedded = |name: &str| Platform::load(tmp.path().join(name)).unwrap().is_embedded();
        assert!(embedded("esp32c6.yaml"), "ESP-IDF is the embedded runtime");
        assert!(
            !embedded("rp2040.yaml"),
            "bare-metal RP2040 was retired with the Rust HAL"
        );
        assert!(
            !embedded("esp32c3.yaml"),
            "bare-metal esp-hal was retired with the Rust HAL"
        );
        assert!(
            !embedded("rpi5.yaml"),
            "a Linux cross-target is a board we ssh into, not one we flash"
        );
    }

    /// An embedded **variant** parses, and carries the facts that make it a distinct
    /// compilation target: its family (what a single backend keys off), its target triple,
    /// and the free-text hints that *focus* a generated implementation.
    ///
    /// Two variants of one family are loaded together on purpose: same `family: esp32`, but
    /// `xtensa-esp32s3-espidf` vs `riscv32imac-esp-espidf` — Xtensa and RISC-V are different
    /// toolchains, so these are two platforms, not one with a runtime switch. That is why
    /// the unit of `Platform` is the variant.
    #[test]
    fn load_esp32_variants_from_yaml() {
        let tmp = tempfile::tempdir().unwrap();
        write_yaml(
            tmp.path(),
            "esp32c6.yaml",
            r#"
id: esp32c6
name: ESP32-C6
os: esp-idf
family: esp32
architecture:
  cpu_family: riscv
  cpu: esp32c6
  endian: little
  target_triple: riscv32imac-esp-espidf
# Free-text guidance for a generated implementation. Inline, so the scalar is exactly the
# string (a block scalar would keep its trailing newline).
library_hints: RISC-V RV32IMAC; no std-vs-no_std choice on this family.
"#,
        );
        write_yaml(
            tmp.path(),
            "esp32s3.yaml",
            r#"
id: esp32s3
name: ESP32-S3
os: esp-idf
family: esp32
architecture:
  cpu_family: xtensa
  cpu: esp32s3
  endian: little
  target_triple: xtensa-esp32s3-espidf
"#,
        );

        let c6 = Platform::load(tmp.path().join("esp32c6.yaml")).unwrap();
        assert_eq!(c6.os, "esp-idf");
        assert_eq!(c6.family.as_deref(), Some("esp32"));
        assert_eq!(c6.architecture.target_triple, "riscv32imac-esp-espidf");
        let hints = c6
            .library_hints
            .as_deref()
            .expect("the hints come from the YAML");
        assert_eq!(
            hints.iter().map(|h| h.text.as_str()).collect::<Vec<_>>(),
            vec!["RISC-V RV32IMAC; no std-vs-no_std choice on this family."],
            "the prose the wizard shows and the fill prompt injects comes from the YAML"
        );
        assert!(
            hints[0].source.is_none() && !hints[0].confirmed,
            "a block scalar states no origin, so none is claimed for it"
        );

        // One family, two compilation targets.
        let all = Platform::load_directory(tmp.path()).unwrap();
        assert_eq!(all.len(), 2);
        assert!(
            all.iter().all(|p| p.family.as_deref() == Some("esp32")),
            "both variants share the family: {all:?}"
        );
        let triples: Vec<&str> = all
            .iter()
            .map(|p| p.architecture.target_triple.as_str())
            .collect();
        assert!(
            triples.contains(&"riscv32imac-esp-espidf")
                && triples.contains(&"xtensa-esp32s3-espidf"),
            "different architectures are different platforms: {triples:?}"
        );
    }

    /// Target-level sysroot sanity: a nonexistent or unpopulated sysroot must be
    /// flagged (the cross-build gate), while a populated one and host platforms
    /// (empty root) pass.
    #[test]
    fn sysroot_ok_detects_missing_and_populated_roots() {
        let tmp = tempfile::tempdir().unwrap();

        // 1. Missing path → blocked.
        let missing = Platform {
            id: "rpi5".into(),
            name: "Raspberry Pi 5".into(),
            os: "linux".into(),
            architecture: PlatformArchitecture {
                cpu_family: "arm".into(),
                cpu: "armv8".into(),
                endian: "little".into(),
                target_triple: "arm-linux-gnueabihf".into(),
                march: None,
            },
            toolchain: PlatformToolchain::default(),
            sysroot: PlatformSysroot {
                root: tmp
                    .path()
                    .join("no-such-sysroot")
                    .to_string_lossy()
                    .to_string(),
                lib_dirs: Vec::new(),
                include_dirs: Vec::new(),
                pkg_config_libdir: Vec::new(),
            },
            family: None,
            chip: None,
            bsp: None,
            image: None,
            device: None,
            library_hints: None,
            provenance: None,
            blocks: None,
        };
        let (ok, reason) = missing.sysroot_ok();
        assert!(!ok, "missing root must be blocked");
        assert!(reason.contains("not a directory"), "reason: {reason}");

        // 2. Empty placeholder root (no usr/) → blocked.
        let placeholder_dir = tmp.path().join("empty-sysroot");
        std::fs::create_dir_all(&placeholder_dir).unwrap();
        let placeholder = Platform {
            id: "rpi5".into(),
            name: "Raspberry Pi 5".into(),
            os: "linux".into(),
            architecture: PlatformArchitecture {
                cpu_family: "arm".into(),
                cpu: "armv8".into(),
                endian: "little".into(),
                target_triple: "arm-linux-gnueabihf".into(),
                march: None,
            },
            toolchain: PlatformToolchain::default(),
            sysroot: PlatformSysroot {
                root: placeholder_dir.to_string_lossy().to_string(),
                lib_dirs: Vec::new(),
                include_dirs: Vec::new(),
                pkg_config_libdir: Vec::new(),
            },
            family: None,
            chip: None,
            bsp: None,
            image: None,
            device: None,
            library_hints: None,
            provenance: None,
            blocks: None,
        };
        let (ok, reason) = placeholder.sysroot_ok();
        assert!(!ok, "empty root must be blocked");
        assert!(reason.contains("not populated"), "reason: {reason}");

        // 3. Populated root (usr/) → passes.
        let populated_dir = tmp.path().join("ok-sysroot");
        std::fs::create_dir_all(populated_dir.join("usr")).unwrap();
        let populated = Platform {
            id: "rpi5".into(),
            name: "Raspberry Pi 5".into(),
            os: "linux".into(),
            architecture: PlatformArchitecture {
                cpu_family: "arm".into(),
                cpu: "armv8".into(),
                endian: "little".into(),
                target_triple: "arm-linux-gnueabihf".into(),
                march: None,
            },
            toolchain: PlatformToolchain::default(),
            sysroot: PlatformSysroot {
                root: populated_dir.to_string_lossy().to_string(),
                lib_dirs: Vec::new(),
                include_dirs: Vec::new(),
                pkg_config_libdir: Vec::new(),
            },
            family: None,
            chip: None,
            bsp: None,
            image: None,
            device: None,
            library_hints: None,
            provenance: None,
            blocks: None,
        };
        assert!(populated.sysroot_ok().0, "populated root must pass");

        // 4. Host platform (empty root) always passes — native builds need no
        // cross sysroot.
        let host = Platform {
            id: "host".into(),
            name: "Host".into(),
            os: "linux".into(),
            architecture: PlatformArchitecture {
                cpu_family: "x86_64".into(),
                cpu: "x86_64".into(),
                endian: "little".into(),
                target_triple: "x86_64-linux-gnu".into(),
                march: None,
            },
            toolchain: PlatformToolchain::default(),
            sysroot: PlatformSysroot::default(),
            family: None,
            chip: None,
            bsp: None,
            image: None,
            device: None,
            library_hints: None,
            provenance: None,
            blocks: None,
        };
        assert!(host.sysroot_ok().0, "host must pass");
    }

    #[test]
    fn discover_directory() {
        let tmp = tempfile::tempdir().unwrap();
        write_yaml(
            tmp.path(),
            "rpi5.yaml",
            r#"
id: rpi5
name: Raspberry Pi 5
os: linux
architecture:
  cpu_family: arm
  cpu: armv8
  endian: little
  target_triple: arm-linux-gnueabihf
toolchain:
  c: clang
  cpp: clang++
  ar: llvm-ar
  strip: llvm-strip
  pkgconfig: /usr/bin/pkg-config
sysroot:
  root: /opt/rpi5-sysroot
  lib_dirs:
    - ${SYSROOT}/usr/lib/arm-linux-gnueabihf
"#,
        );
        // A non-yaml file must be ignored.
        write_yaml(tmp.path(), "README.txt", "not a platform");

        let platforms = Platform::load_directory(tmp.path()).unwrap();
        assert_eq!(platforms.len(), 1);
        assert_eq!(platforms[0].id, "rpi5");
    }

    /// A picture named as a bare filename is resolved against the YAML that named it — one absolute
    /// path reaches the graph, so no client has to know where the catalogue lives. An `http(s)` URL
    /// is already absolute and is left alone.
    #[test]
    fn a_board_picture_resolves_beside_its_yaml_and_urls_are_left_alone() {
        let tmp = tempfile::tempdir().unwrap();
        write_yaml(
            tmp.path(),
            "board.yaml",
            "id: board\nname: Board\nos: esp-idf\nchip: esp32s3\nimage: board.png\n",
        );
        write_yaml(
            tmp.path(),
            "remote.yaml",
            "id: remote\nname: Remote\nos: linux\nchip: broadcom-bcm2712\n\
             image: https://example.com/board.png\n",
        );

        let loaded = Platform::load_directory(tmp.path()).unwrap();
        let board = loaded.iter().find(|p| p.id == "board").expect("board");
        let expected = tmp.path().join("board.png").to_string_lossy().into_owned();
        assert_eq!(board.image.as_deref(), Some(expected.as_str()));

        let remote = loaded.iter().find(|p| p.id == "remote").expect("remote");
        assert_eq!(
            remote.image.as_deref(),
            Some("https://example.com/board.png"),
            "a URL is not a path to join"
        );
    }

    /// A platform's `device:` block is what turns a target into something Spire
    /// can talk to: an MCP endpoint on the board plus a deploy destination.
    #[test]
    fn device_block_maps_to_device_mcp_config() {
        let platform: Platform = serde_yaml::from_str(
            r#"
id: rpi5
name: Raspberry Pi 5
os: linux
architecture:
  cpu_family: aarch64
  cpu: armv8-a
  endian: little
  target_triple: aarch64-linux-gnu
toolchain:
  c: clang
  cpp: clang++
  ar: llvm-ar
  strip: llvm-strip
sysroot:
  root: /opt/cross/sysroot/rpi5
device:
  mcp:
    url: http://rpi5.local:8737/mcp
    token: board-secret
  deploy:
    dest: /home/pi/ai-traps
"#,
        )
        .unwrap();

        assert_eq!(
            platform.device_server_name().as_deref(),
            Some("device-rpi5")
        );

        let config = platform.device_mcp_config().expect("device MCP config");
        assert_eq!(config.name, "device-rpi5");
        assert!(
            !config.autostart,
            "a board must not be contacted by the client's ConnectAll"
        );
        match config.transport {
            spire_core::mcp::client::TransportConfig::Http { url, headers } => {
                assert_eq!(url, "http://rpi5.local:8737/mcp");
                assert_eq!(
                    headers.get("Authorization").map(String::as_str),
                    Some("Bearer board-secret")
                );
            }
            other => panic!("expected an HTTP transport, got {other:?}"),
        }

        let deploy = platform
            .device
            .as_ref()
            .and_then(|device| device.deploy.as_ref())
            .expect("deploy block");
        assert_eq!(deploy.dest, "/home/pi/ai-traps");
    }

    /// A platform with no `device:` is host-only: no server name, no config, and
    /// no `Authorization` header invented.
    #[test]
    fn platform_without_device_has_no_device_config() {
        let platform: Platform = serde_yaml::from_str(
            r#"
id: host
name: Host
os: linux
architecture:
  cpu_family: x86_64
  cpu: x86_64
  endian: little
  target_triple: x86_64-linux-gnu
toolchain:
  c: clang
  cpp: clang++
  ar: llvm-ar
  strip: llvm-strip
sysroot:
  root: ""
"#,
        )
        .unwrap();

        assert!(platform.device.is_none());
        assert_eq!(platform.device_server_name(), None);
        assert!(platform.device_mcp_config().is_none());
    }

    /// An endpoint without a token still yields a config — just no auth header —
    /// and a blank URL is not a device at all.
    #[test]
    fn device_config_handles_missing_and_blank_tokens() {
        // Built by hand (not from the registry) so the test is hermetic.
        let mut platform = Platform {
            id: "rpi5".into(),
            name: "Raspberry Pi 5".into(),
            os: "linux".into(),
            architecture: PlatformArchitecture {
                cpu_family: "aarch64".into(),
                cpu: "armv8-a".into(),
                endian: "little".into(),
                target_triple: "aarch64-linux-gnu".into(),
                march: None,
            },
            toolchain: PlatformToolchain::default(),
            sysroot: PlatformSysroot::default(),
            family: None,
            chip: None,
            bsp: None,
            image: None,
            device: None,
            library_hints: None,
            provenance: None,
            blocks: None,
        };

        platform.device = Some(PlatformDevice {
            mcp: Some(PlatformDeviceMcp {
                url: "http://rock3c.local:8737/mcp".into(),
                token: Some("   ".into()),
            }),
            deploy: None,
        });
        let config = platform
            .device_mcp_config()
            .expect("blank token still configures");
        match config.transport {
            spire_core::mcp::client::TransportConfig::Http { headers, .. } => {
                assert!(headers.is_empty(), "blank token must not produce a header");
            }
            other => panic!("expected an HTTP transport, got {other:?}"),
        }

        platform.device = Some(PlatformDevice {
            mcp: Some(PlatformDeviceMcp {
                url: "  ".into(),
                token: None,
            }),
            deploy: None,
        });
        assert_eq!(platform.device_server_name(), None);
        assert!(platform.device_mcp_config().is_none());
    }

    /// `device_platforms_in()` is the coordinator's view of the registry: only
    /// platforms with a board. Takes an explicit directory so the test never
    /// touches the process-global `SPIRE_PLATFORM_DIR`.
    #[test]
    fn device_platforms_filters_the_registry() {
        let tmp = tempfile::tempdir().unwrap();
        write_yaml(
            tmp.path(),
            "rpi5.yaml",
            r#"
id: rpi5
name: Raspberry Pi 5
os: linux
architecture:
  cpu_family: aarch64
  cpu: armv8-a
  endian: little
  target_triple: aarch64-linux-gnu
toolchain:
  c: clang
  cpp: clang++
  ar: llvm-ar
  strip: llvm-strip
sysroot:
  root: /opt/cross/sysroot/rpi5
device:
  mcp:
    url: http://rpi5.local:8737/mcp
"#,
        );
        write_yaml(
            tmp.path(),
            "host.yaml",
            r#"
id: host
name: Host
os: linux
architecture:
  cpu_family: x86_64
  cpu: x86_64
  endian: little
  target_triple: x86_64-linux-gnu
toolchain:
  c: clang
  cpp: clang++
  ar: llvm-ar
  strip: llvm-strip
sysroot:
  root: ""
"#,
        );

        let devices = Platform::device_platforms_in(tmp.path());

        assert_eq!(devices.len(), 1, "host has no board: {devices:?}");
        assert_eq!(devices[0].id, "rpi5");
        assert_eq!(
            devices[0].device_server_name().as_deref(),
            Some("device-rpi5")
        );
    }

    // ============================================================================
    // Catalogue schema — `validate_doc`, the one rule set the loader and the
    // capture tool's `platform/validate` share
    // ============================================================================

    /// The refusals a YAML document earns, exactly as `Platform::load` asks for them: the document
    /// is parsed to a `Value` first, so a schema refusal is distinguishable from a YAML error.
    fn refusals(yaml: &str) -> Vec<String> {
        let doc: serde_json::Value = serde_yaml::from_str(yaml).unwrap();
        Platform::validate_doc(&doc)
    }

    /// A chip document whose only variables are its architecture, so a test can vary one fact.
    fn chip_doc(cpu_family: &str, cpu: &str, triple: &str) -> String {
        format!(
            "id: {cpu}\nname: Chip\nos: esp-idf\nfamily: esp32\n\
             library_hints: \"- IDF target {cpu}\"\n\
             architecture:\n  cpu_family: {cpu_family}\n  cpu: {cpu}\n  endian: little\n  \
             target_triple: {triple}\n\
             capabilities:\n  radio:\n    wifi: {{ standard: \"802.11bgn\", bands: [\"2.4g\"] }}\n"
        )
    }

    /// A chip's core set is legal and complete, so a well-formed entry earns **nothing** — the
    /// baseline every refusal below is measured against.
    #[test]
    fn a_complete_chip_earns_no_refusal() {
        let out = refusals(&chip_doc("xtensa", "esp32s3", "xtensa-esp32s3-espidf"));
        assert!(out.is_empty(), "{out:?}");
    }

    /// **Both spellings are true of the same chip**, and both are in the catalogue: the vendor
    /// gcc's (`-elf`, and the family-wide `riscv32-esp-elf`) and rustc's (`-espidf`). Neither is
    /// refused, so the rule pins the *chip*, not a dialect.
    #[test]
    fn both_spellings_of_a_chips_triple_are_accepted() {
        for (cpu_family, cpu, triple) in [
            ("xtensa", "esp32", "xtensa-esp32-elf"),
            ("xtensa", "esp32", "xtensa-esp32-espidf"),
            ("xtensa", "esp32s3", "xtensa-esp32s3-elf"),
            ("xtensa", "esp32s3", "xtensa-esp32s3-espidf"),
            ("riscv", "esp32c3", "riscv32-esp-elf"),
            ("riscv", "esp32c3", "riscv32imc-esp-espidf"),
            ("riscv", "esp32c6", "riscv32-esp-elf"),
            ("riscv", "esp32c6", "riscv32imac-esp-espidf"),
            ("riscv", "esp32p4", "riscv32imafc-esp-espidf"),
            ("riscv", "esp32s31", "riscv32imafc-esp-espidf"),
        ] {
            let out = refusals(&chip_doc(cpu_family, cpu, triple));
            assert!(out.is_empty(), "{cpu} with {triple} must pass: {out:?}");
        }
    }

    /// A triple copied from **another chip or another world** is refused, and the refusal names the
    /// triple the chip does build with — that copy is the drift this check exists for.
    #[test]
    fn a_triple_naming_another_chip_is_refused() {
        for (cpu_family, cpu, triple) in [
            ("xtensa", "esp32s3", "xtensa-esp32-elf"),
            ("xtensa", "esp32s3", "xtensa-esp32s3-linux-gnu"),
            ("xtensa", "esp32s3", "thumbv6m-none-eabi"),
            ("riscv", "esp32c6", "riscv32imc-esp-espidf"),
            ("riscv", "esp32c3", "riscv32imac-esp-espidf"),
            ("riscv", "esp32c3", "riscv32imc-unknown-none-elf"),
        ] {
            let out = refusals(&chip_doc(cpu_family, cpu, triple));
            assert!(
                out.iter()
                    .any(|r| r.starts_with(&format!("`target_triple` is `{triple}`"))),
                "{cpu} with {triple} must be refused by name: {out:?}"
            );
        }
    }

    /// The refusal names the accepted triples, so the next attempt is a correction: for xtensa the
    /// vendor gcc and rustc spellings of that chip, for riscv the family-wide gcc one plus the
    /// chip's own rustc row.
    #[test]
    fn a_refused_triple_names_the_chip_it_should_have_been() {
        let out = refusals(&chip_doc("xtensa", "esp32s3", "xtensa-esp32-elf"));
        assert_eq!(
            out,
            vec![
                "`target_triple` is `xtensa-esp32-elf`; `esp32s3` under ESP-IDF builds with \
                 `xtensa-esp32s3-elf` (the vendor gcc) or `xtensa-esp32s3-espidf` (rustc)"
                    .to_string()
            ],
            "the refusal names both accepted spellings"
        );
        let out = refusals(&chip_doc("riscv", "esp32c6", "riscv32imc-esp-espidf"));
        assert_eq!(
            out,
            vec![
                "`target_triple` is `riscv32imc-esp-espidf`; `esp32c6` under ESP-IDF builds with \
                 `riscv32-esp-elf` (the vendor gcc) or `riscv32imac-esp-espidf` (rustc)"
                    .to_string()
            ]
        );
    }

    /// A chip that has not been heard of yet is held to the **format** of its family's rustc
    /// triple (`riscv32<isa>-esp-espidf`), so a capture can describe new silicon without a table
    /// edit — while a C triple can still never pass as an ESP-IDF riscv one.
    #[test]
    fn an_unknown_riscv_chip_is_held_to_the_triple_format() {
        let out = refusals(&chip_doc("riscv", "esp32h4", "riscv32imac-esp-espidf"));
        assert!(out.is_empty(), "{out:?}");
        let out = refusals(&chip_doc(
            "riscv",
            "esp32h4",
            "riscv32imac-unknown-none-elf",
        ));
        assert_eq!(
            out,
            vec![
                "`target_triple` is `riscv32imac-unknown-none-elf`; an ESP-IDF riscv chip builds \
                 with `riscv32-esp-elf` (the vendor gcc) or `riscv32<isa>-esp-espidf` (rustc)"
                    .to_string()
            ]
        );
    }

    /// `endian` and `cpu_family` are target facts an ESP-IDF chip owns, and a value outside the set
    /// each can take is refused — a chip with `cpu_family: arm` is not one this tree builds.
    #[test]
    fn a_chips_endian_and_cpu_family_are_refused_by_value() {
        let out = refusals(&chip_doc("arm", "esp32s3", "xtensa-esp32s3-espidf"));
        assert!(
            out.iter().any(|r| r.starts_with("`cpu_family` is `arm`;")),
            "the family is refused by name: {out:?}"
        );

        let yaml = chip_doc("xtensa", "esp32s3", "xtensa-esp32s3-espidf")
            .replace("endian: little", "endian: middle");
        let out = refusals(&yaml);
        assert!(
            out.iter().any(|r| r.starts_with("`endian` is `middle`;")),
            "the endian is refused by name: {out:?}"
        );
    }

    /// A board-only field that does **not** declare a board (`bsp`, `image`) is refused on a chip
    /// as a board's, not as an unknown key: the message says which half of the catalogue the field
    /// belongs to, because that is the correction.
    #[test]
    fn a_board_field_on_a_chip_is_refused_as_a_boards() {
        for field in ["bsp", "image"] {
            let yaml = format!(
                "{}{field}:\n",
                chip_doc("xtensa", "esp32s3", "xtensa-esp32s3-espidf")
            );
            let out = refusals(&yaml);
            assert_eq!(
                out,
                vec![format!(
                    "`{field}` belongs to a board; a chip is silicon and must not carry it"
                )],
                "{field} must be refused as a board's"
            );
        }
    }

    /// The shape is the **document's**, not the store's: a chip that adds a board block (`pins:`,
    /// `devices:`, `chip:` …) is read as a board, so the chip facts it still carries are refused as
    /// a board restating them. The drift is caught from either end — the file cannot pass as a
    /// valid chip wherever it is stored.
    #[test]
    fn a_chip_that_adds_a_board_block_is_read_as_a_board_and_refused() {
        let yaml = format!(
            "{}pins:\n  led: {{ pin: GPIO8 }}\n",
            chip_doc("xtensa", "esp32s3", "xtensa-esp32s3-espidf")
        );
        let out = refusals(&yaml);
        assert_eq!(
            out,
            vec![
                "`architecture` is the chip's build fact; an ESP-IDF board resolves it through \
                 `chip:` and must not restate it"
                    .to_string(),
                "`capabilities` belongs to a chip; a board declares what it makes available in \
                 `realized`"
                    .to_string(),
            ]
        );
    }

    /// An ESP-IDF board resolves its build facts through `chip:`; restating them is the second
    /// source this split exists to remove, so each one is refused by name, and a field no shape
    /// knows is refused as unknown with the list of what a board may carry.
    #[test]
    fn an_esp_idf_board_restating_its_chips_facts_is_refused() {
        let yaml = "id: b\nname: B\nos: esp-idf\nchip: esp32s3\n\
                    architecture:\n  cpu_family: xtensa\n  cpu: esp32s3\n  endian: little\n  \
                    target_triple: xtensa-esp32s3-espidf\n\
                    capabilities:\n  radio:\n    wifi: { standard: \"802.11bgn\" }\n\
                    flash_size: 8MB\n";
        let out = refusals(yaml);
        assert_eq!(
            out,
            vec![
                "`architecture` is the chip's build fact; an ESP-IDF board resolves it through \
                 `chip:` and must not restate it"
                    .to_string(),
                "`capabilities` belongs to a chip; a board declares what it makes available in \
                 `realized`"
                    .to_string(),
                "unknown field `flash_size` on a board; allowed: id, name, os, family, chip, bsp, \
                 image, device, realized, devices, pins, companions, library_hints, provenance"
                    .to_string(),
            ]
        );
    }

    /// A board whose `os` is **not** `esp-idf` is also its own target — a Linux SBC — so it may
    /// carry the build facts no chip entry stands behind. The same fields are refused on an
    /// ESP-IDF board, which is what makes the rule about *who owns the fact*, not about the field.
    #[test]
    fn a_linux_board_may_state_its_own_build_facts() {
        let yaml = "id: rpi5\nname: Raspberry Pi 5\nos: linux\nchip: broadcom-bcm2712\n\
                    image: rpi5.png\n\
                    architecture:\n  cpu_family: aarch64\n  cpu: arm-v8-a\n  endian: little\n  \
                    target_triple: aarch64-linux-gnu\n";
        let out = refusals(yaml);
        assert!(out.is_empty(), "{out:?}");
    }

    /// A chip **owns its build facts** — `build_facts` reads `architecture`, `toolchain` and
    /// `sysroot` off the chip — so a Linux SoC entry that is a chip in the graph (`a7s` and `a7z`
    /// both name `chip: allwinner-a733`) states its cross-toolchain and sysroot and earns nothing.
    /// This is the entry the real catalogue carries, and refusing the three fields on a target
    /// would have refused the very thing it exists to hold.
    #[test]
    fn a_linux_soc_chip_states_its_own_toolchain_and_sysroot() {
        let out = refusals(
            "id: allwinner-a733\nname: Allwinner A733\nos: linux\nfamily: allwinner\n\
             architecture:\n  cpu_family: aarch64\n  cpu: armv8-a\n  endian: little\n  \
             target_triple: aarch64-linux-gnu\n\
             toolchain:\n  c: /opt/cross/bin/aarch64-linux-gnu-clang\n\
             sysroot:\n  root: /opt/cross/sysroot/cubie-a7s\n\
             device:\n  mcp: { command: spire-target-mcp }\n\
             capabilities:\n  compute:\n    cpu: { cores: 8 }\n",
        );
        assert!(out.is_empty(), "{out:?}");

        // A board block on it is still refused: an SoC is not a board.
        let out = refusals(
            "id: allwinner-a733\nname: A733\nos: linux\nbsp: radxa/zero-3w\n\
             capabilities:\n  compute:\n    cpu: { cores: 8 }\n",
        );
        assert_eq!(
            out,
            vec!["`bsp` belongs to a board; a chip is silicon and must not carry it".to_string()]
        );
    }

    /// A chip on another runtime (`os: esp-hal`) is still a chip: `capabilities` is the chip-only
    /// block, so the document reads as silicon, keeps its own schema, and is **not** held to the
    /// ESP-IDF value rules — those are the runtime's promise, not the schema's. A board field is
    /// still refused, so the shape cannot be used to smuggle board facts onto silicon.
    #[test]
    fn a_chip_on_another_runtime_keeps_the_chip_schema() {
        let hal = |extra: &str| {
            format!(
                "id: esp32c5\nname: ESP32-C5\nos: esp-hal\n{extra}\
                 capabilities:\n  radio:\n    wifi: {{ standard: \"802.11ax\" }}\n"
            )
        };
        let out = refusals(&hal(""));
        assert!(out.is_empty(), "{out:?}");

        // A triple ESP-IDF would refuse is not this document's business: nothing here is an
        // ESP-IDF build.
        let out = refusals(&hal(
            "architecture:\n  cpu_family: riscv\n  cpu: esp32c5\n  endian: little\n  \
             target_triple: riscv32-unknown-none-elf\n",
        ));
        assert!(out.is_empty(), "{out:?}");

        let out = refusals(&hal("bsp: waveshare/esp32_p4_platform\n"));
        assert_eq!(
            out,
            vec!["`bsp` belongs to a board; a chip is silicon and must not carry it".to_string()]
        );
    }

    /// The caller-facing proof: one invalid entry fails the whole directory load and the error
    /// names the file and the field — no entry vanishes with a warning and reads as "no boards".
    #[test]
    fn one_invalid_entry_fails_the_whole_directory_load() {
        let _lock = crate::PLATFORM_DIR_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let tmp = tempfile::tempdir().unwrap();
        write_yaml(
            tmp.path(),
            "esp32s3.yaml",
            "id: esp32s3\nname: ESP32-S3\nos: esp-idf\narchitecture:\n  cpu_family: xtensa\n  \
             cpu: esp32s3\n  endian: little\n  target_triple: xtensa-esp-elf\n",
        );
        let err = Platform::load_directory(tmp.path())
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("esp32s3.yaml") && err.contains("`target_triple` is `xtensa-esp-elf`"),
            "the failure names the file and the field: {err}"
        );
    }

    /// A catalogue entry renders and parses back with its **capability blocks** at top level and its
    /// **structured provenance** — the two things the old reader recovered by re-parsing the file.
    /// The render is the version history's canonical form, so this round-trip is what makes a
    /// rollback faithful.
    #[test]
    fn a_catalogue_entry_renders_and_parses_back_with_its_blocks_and_provenance() {
        let yaml = "id: m5stack-core-s3\n\
                    name: M5Stack Core S3\n\
                    os: esp-idf\n\
                    chip: esp32s3\n\
                    library_hints:\n  - text: the Grove port shares I2C with the internal bus\n    \
                    source: https://example.com/pinout\n    confirmed: true\n  \
                    - text: GPIO0 is a strapping pin\n    source: schematic p.2\n    \
                    confirmed: false\n\
                    pins:\n  i2c: { sda: GPIO7, scl: GPIO8 }\n\
                    realized:\n  media:\n    camera: { interface: mipi-csi }\n\
                    provenance:\n  pins.i2c.sda:\n    source: https://example.com/pinout\n    \
                    confirmed: true\n";
        let board = Platform::parse_catalogue_yaml(yaml).expect("parse");
        assert_eq!(board.chip.as_deref(), Some("esp32s3"));

        let blocks = board.blocks.as_ref().expect("the entry declares blocks");
        assert_eq!(blocks["pins"]["i2c"]["sda"], "GPIO7");
        assert_eq!(
            blocks["realized"]["media"]["camera"]["interface"],
            "mipi-csi"
        );

        let prov = board.provenance.as_ref().expect("provenance parsed");
        assert!(prov["pins.i2c.sda"].confirmed);
        assert_eq!(
            prov["pins.i2c.sda"].source.as_deref(),
            Some("https://example.com/pinout")
        );

        // A hint carries its own origin, so it is not a `provenance:` path.
        let hints = board.library_hints.as_deref().expect("hints parsed");
        assert_eq!(hints.len(), 2, "{hints:?}");
        assert!(hints[0].confirmed);
        assert_eq!(
            hints[0].source.as_deref(),
            Some("https://example.com/pinout")
        );
        assert!(
            !hints[1].confirmed && hints[1].source.is_some(),
            "an origin that is stated but not confirmed is kept as it was written"
        );

        // The rendered form keeps the blocks at top level, never under a `blocks:` wrapper.
        let rendered = board.render_catalogue_yaml();
        assert!(
            !rendered.contains("\nblocks:"),
            "no `blocks:` wrapper in the catalogue YAML: {rendered}"
        );
        assert!(rendered.contains("pins:"), "{rendered}");
        assert!(
            rendered.contains("text: the Grove port shares I2C with the internal bus")
                && rendered.contains("source: https://example.com/pinout")
                && rendered.contains("confirmed: true"),
            "the hints render as records, so a seed converts the first time it is exported: \
             {rendered}"
        );

        // Parse back: the whole entry survives the render → parse round-trip.
        let again = Platform::parse_catalogue_yaml(&rendered).expect("re-parse");
        assert_eq!(again.blocks, board.blocks);
        assert_eq!(again.provenance, board.provenance);
        assert_eq!(again.library_hints, board.library_hints);
        assert_eq!(again.id, board.id);
        assert_eq!(again.chip, board.chip);
    }

    /// A seed written in the block-scalar spelling still loads: one hint per non-empty line, no
    /// origin claimed for any of them — and the export writes the record form.
    #[test]
    fn a_prose_hint_block_scalar_loads_as_lines_with_no_origin() {
        let yaml = "id: esp32c6\nname: ESP32-C6\nos: esp-idf\nfamily: esp32\n\
                    library_hints: |\n  - RISC-V RV32IMAC\n  - Wi-Fi 6 via ESP-IDF 5.x\n";
        let chip = Platform::parse_catalogue_yaml(yaml).expect("parse");
        let hints = chip.library_hints.as_deref().expect("hints parsed");
        assert_eq!(
            hints.iter().map(|h| h.text.as_str()).collect::<Vec<_>>(),
            vec!["- RISC-V RV32IMAC", "- Wi-Fi 6 via ESP-IDF 5.x"],
            "one hint per non-empty line, kept as written"
        );
        assert!(
            hints.iter().all(|h| h.source.is_none() && !h.confirmed),
            "a block scalar names no origin, so none is invented for it"
        );
        let rendered = chip.render_catalogue_yaml();
        assert!(
            rendered.contains("text:") && rendered.contains("confirmed: false"),
            "the export writes the record form: {rendered}"
        );
        assert!(
            !rendered.contains("library_hints: |"),
            "the block-scalar spelling is read, never written back: {rendered}"
        );
    }

    /// The provenance rule, at the loader: a fact marked confirmed names its origin, and a hint that
    /// puts its origin in the `provenance:` map is refused by name (that was the pre-record
    /// spelling). An origin that is stated but unconfirmed is honest and is not refused.
    #[test]
    fn a_confirmed_fact_needs_a_source_and_a_hint_keeps_its_own() {
        fn refused(yaml: &str) -> Vec<String> {
            let doc: serde_json::Value = serde_yaml::from_str(yaml).expect("the fixture is YAML");
            Platform::validate_doc(&doc)
        }

        let unsourced = refused(
            "id: b\nname: B\nos: esp-idf\nchip: c\npins:\n  i2c: { sda: GPIO7 }\n\
             provenance:\n  pins.i2c.sda:\n    confirmed: true\n",
        );
        assert!(
            unsourced
                .iter()
                .any(|r| r.contains("`pins.i2c.sda`") && r.contains("names no `source`")),
            "{unsourced:?}"
        );

        let hint_key = refused(
            "id: b\nname: B\nos: esp-idf\nchip: c\n\
             provenance:\n  library_hints.0:\n    source: x\n    confirmed: true\n",
        );
        assert!(
            hint_key
                .iter()
                .any(|r| r.contains("library_hints.0") && r.contains("its own `source`")),
            "the pre-record spelling is refused by name: {hint_key:?}"
        );

        let hint_confirmed = refused(
            "id: b\nname: B\nos: esp-idf\nchip: c\n\
             library_hints:\n  - text: a strapping pin\n    confirmed: true\n",
        );
        assert!(
            hint_confirmed
                .iter()
                .any(|r| r.contains("library_hints[0]") && r.contains("names no `source`")),
            "{hint_confirmed:?}"
        );

        let honest = refused(
            "id: b\nname: B\nos: esp-idf\nchip: c\n\
             library_hints:\n  - text: a strapping pin\n    source: schematic\n    confirmed: false\n\
             provenance:\n  pins.i2c.sda:\n    source: schematic\n    confirmed: true\n",
        );
        assert!(
            honest.is_empty(),
            "an unconfirmed origin is honest: {honest:?}"
        );
    }

    /// **A rendered board is a document the loader accepts.** The render is what `platform/write`
    /// exports and what a fresh graph is seeded from, so a board whose render restated its chip's
    /// build facts — the model always holds `architecture`, `toolchain` and `sysroot`, empty or
    /// defaulted — would export a file `validate_doc` refuses, and the next startup would refuse the
    /// whole catalogue.
    #[test]
    fn a_rendered_board_is_a_catalogue_document_the_loader_accepts() {
        let yaml = "id: m5stack-core-s3\nname: M5Stack Core S3\nos: esp-idf\nchip: esp32s3\n\
                    pins:\n  i2c: { sda: GPIO7, scl: GPIO8 }\n";
        let board = Platform::parse_catalogue_yaml(yaml).expect("parse");
        let rendered = board.render_catalogue_yaml();
        let doc: serde_json::Value = serde_yaml::from_str(&rendered).expect("the render parses");
        assert_eq!(
            Platform::validate_doc(&doc),
            Vec::<String>::new(),
            "the rendered board is refused by the loader: {rendered}"
        );
        for absent in ["architecture", "toolchain", "sysroot"] {
            assert!(
                doc.get(absent).is_none(),
                "a board does not state `{absent}` — it is its chip's: {rendered}"
            );
        }

        // A target of its own keeps them: dropping a *stated* block would lose a fact.
        let chip = Platform::parse_catalogue_yaml(
            "id: esp32s3\nname: ESP32-S3\nos: esp-idf\narchitecture:\n  cpu_family: xtensa\n  \
             cpu: esp32s3\n  endian: little\n  target_triple: xtensa-esp32s3-espidf\n",
        )
        .expect("parse chip");
        let doc: serde_json::Value =
            serde_yaml::from_str(&chip.render_catalogue_yaml()).expect("the render parses");
        assert_eq!(
            doc["architecture"]["target_triple"], "xtensa-esp32s3-espidf",
            "a chip states its own build facts and keeps them in its render"
        );
        assert_eq!(Platform::validate_doc(&doc), Vec::<String>::new());
    }
}
