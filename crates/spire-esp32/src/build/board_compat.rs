// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! **The board's wiring, held against the design** — every resource resolved against the board that
//! would carry it.
//!
//! [`validate`](crate::build::application_spec::validate) holds a composition together *structurally*:
//! its units, its messages, its wiring, its facets. It cannot say whether the hardware it declares
//! exists, because it is a pure function of the spec and the board is somewhere else — which is how a
//! design reached the compiler with a SEN66 on an I²C bus, an RTC it expected to be a wall clock, and
//! a board whose silicon had no crystal. This module is that missing half: it reads the **board's own
//! facts** and answers three questions per resource.
//!
//! 1. **Is it there?** A part reached `via: board` must be a capability the board *realizes*; a part
//!    on a `bus` must be a bus the board wires. Absent either, the design names hardware the board
//!    does not have, and no amount of filling will make it.
//! 2. **Does the address hold?** A bus is multi-drop: sharing it is normal, sharing an *address* is
//!    not. A resource whose address a fitted part already answers on the same bus is refused, naming
//!    the part — the collision is invisible in the design and unmissable on the wire.
//! 3. **Do the properties agree?** A capability is not only its existence: the WIFI6 board realizes
//!    `timekeeping.rtc` from the P4's internal RC32K, which drifts and stops at power-off. The role
//!    matches and the *property* does not, so the one property a design depends on for correctness is
//!    read here and refused by name.
//!
//! What comes back is also the **proposed wiring** — the pins this board gives each bus — so a
//! reviewer reads `sen66 on i2c (sda=GPIO7, scl=GPIO8) at 0x6B` rather than a bus name nobody can
//! check against a schematic.
//!
//! ## Where the facts come from
//!
//! The board's YAML entry, read through the **same** reader the seeder uses
//! ([`capability_blocks`](crate::actors::platform_codec::capability_blocks)): `pins`, `devices`,
//! `companions`, `realized`. It is a read of the file rather than of the graph for one reason — this
//! runs where a design is *read*, synchronously and often, in a process that may have no graph at all
//! (a tool, a test, a CLI reading an existing tree) — and it cannot disagree with the graph for one
//! reason: both are that file, parsed by that reader. It is not a second *statement* of the board
//! facts; a second statement is what the graph would be if this had been typed out again in code.
//!
//! ## What it deliberately does not do
//!
//! It does not re-state [`validate`](crate::build::application_spec::validate)'s rules: a resource
//! with no `via`, an unknown role, a resource two units use — all of those are refused there, and one
//! rule with two implementations is the drift this codebase keeps removing. It is a **query over the
//! board**, asked of the design.

use serde::Serialize;
use serde_json::{Map, Value};

use crate::build::application_spec::{ApplicationSpec, ResourceVia};

/// Alternate spellings of one wiring function.
///
/// A design names the bus it *speaks* (`sdmmc`), while the board's `pins:` names the peripheral's
/// function (`sd`) — the same wire under the protocol's name and the board's. The catalogue writes
/// `sd` because that is the function; the design writes `sdmmc` because that is the protocol. Both are
/// right, so both resolve; anything not in this table has to match as written.
const BUS_ALIASES: [(&str, &str); 1] = [("sdmmc", "sd")];

/// One bus, as this board wires it.
struct BusWiring {
    /// The `pins:` function that carries it (`i2c`, `sd`) — what the review shows.
    function: String,
    /// The assignment, `sda=GPIO7, scl=GPIO8` — the line a person checks against the schematic.
    pins: String,
    /// The same assignment **per wire**, so a caller that has to *write code* from it knows which GPIO
    /// is which — the display string is for a person, this is for the scaffold.
    signals: Vec<PinSignal>,
}

/// One wire of one bus: the signal the board names and the pin it is on.
///
/// A board states its wiring as `pins: { i2c: { sda: GPIO7, scl: GPIO8 } }`, and the two facts in
/// each entry are what a bus has to be opened *with*: `sda` and `scl` are not interchangeable, so a
/// caller handed the line `sda=GPIO7, scl=GPIO8` and nothing else would have to take it apart again.
/// This is that entry, kept apart — emptied when the bus is written in a structure whose wires the
/// catalogue does not name (an SDIO link's six lines, say), because a guess about which wire is which
/// is worse than no statement at all.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PinSignal {
    /// The board's own name for the wire (`sda`, `scl`, `clk`, `cmd`, `d0`…).
    pub signal: String,
    /// The pin it is on, as the catalogue writes it (`GPIO7`).
    pub pin: String,
}

/// The wires a bus written as a **pair** carries, in the order the catalogue writes them.
///
/// A board may write a port as one line — `i2c: [GPIO2, GPIO1]` — rather than as a map, and the
/// catalogue's own comment says what that pair is: SDA then SCL. That is the one order this module
/// can name; every other array is a list of pins whose meaning is the schematic's, so it comes back
/// unnamed rather than half-guessed.
const PAIR_SIGNALS: [(&str, [&str; 2]); 1] = [("i2c", ["sda", "scl"])];

/// **A board's facts**, as its catalogue entry states them.
///
/// Only what a design can be resolved against: the wiring (`pins`), the parts fitted on it
/// (`devices`), the silicon it carries beside its chip (`companions`), the capabilities it
/// `realized`, and the capabilities its **chip** declares. The derived answers (`chip`, `bsp`)
/// travel along because a refusal reads better when it can name the board rather than an id.
#[derive(Debug, Clone)]
pub struct BoardFacts {
    pub id: String,
    pub chip: String,
    pub bsp: String,
    pins: Map<String, Value>,
    devices: Map<String, Value>,
    companions: Vec<Value>,
    realized: Value,
    /// The **silicon's own** capabilities (`capabilities:` from the chip entry, folded in by
    /// [`Self::load`]). Kept apart from `realized` on purpose: a board realizes what is *on it*
    /// (`media.display`, a fitted radio), while the chip *is* what its silicon can do
    /// (`radio.bluetooth`, `radio.wifi`). A design that names `radio.bluetooth` is naming the
    /// silicon, not a part on a bus — so this is what tells the model the radio is already there,
    /// rather than a capability it has to invent hardware for.
    capabilities: Value,
}

/// **One catalogue entry, looked up in a store list the caller already derived.**
///
/// [`Platform::load_registry`](crate::platform::Platform::load_registry) walks [`Platform::stores`]
/// and derives it from the environment on every call. [`BoardFacts::load`] derives it once and hands
/// it here, because the lookup and the reads that follow it are one catalogue: entry and blocks have
/// to come from the same list, or an entry the lookup found is asked for again in a store it is not
/// in. The walk is the registry's — stores in resolution order, an absent store contributes nothing,
/// a store that is present and unreadable is an error — and the first entry with the id is the one
/// the registry's own dedup would keep.
fn board_in(
    stores: &[std::path::PathBuf],
    id: &str,
) -> Result<Option<crate::platform::Platform>, String> {
    let mut entries = Vec::new();
    for dir in stores {
        if !dir.is_dir() {
            continue;
        }
        entries.extend(
            crate::platform::Platform::load_directory(dir)
                .map_err(|e| format!("the board catalogue could not be read: {e}"))?,
        );
    }
    Ok(entries.into_iter().find(|platform| platform.id == id))
}

impl BoardFacts {
    /// The facts an entry's capability blocks carry, with the board's own derived answers.
    ///
    /// Separate from [`Self::load`] so the resolution is testable without a catalogue on disk — the
    /// fixtures in this module's tests are boards, written the way the catalogue writes them.
    pub fn from_blocks(id: &str, chip: &str, bsp: &str, blocks: &Value) -> BoardFacts {
        BoardFacts {
            id: id.to_string(),
            chip: chip.to_string(),
            bsp: bsp.to_string(),
            pins: blocks
                .get("pins")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default(),
            devices: blocks
                .get("devices")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default(),
            companions: blocks
                .get("companions")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
            realized: blocks.get("realized").cloned().unwrap_or(Value::Null),
            capabilities: blocks.get("capabilities").cloned().unwrap_or(Value::Null),
        }
    }

    /// Read a board out of **the catalogue** — `boards/<id>.yaml`, through the same reader the seeder
    /// uses, so the facts a design is checked against are the facts the graph holds.
    ///
    /// The three stores are derived **once** for the whole load. They are the environment's answer
    /// (`$SPIRE_BOARD_DIR`, `$SPIRE_PLATFORM_DIR`, `$SPIRE_CHIP_DIR`), and this load reads them three
    /// times — to find the entry, to read its blocks, to fold in its chip. Derived afresh for each
    /// read, a store that moved under the process between two of them is seen by the lookup and
    /// missed by the blocks read: the board is *found* and comes back with no `pins` at all, and the
    /// design is then refused for hardware the board does have ("it declares no wiring at all").
    pub fn load(board_id: &str) -> Result<BoardFacts, String> {
        let id = board_id.trim();
        if id.is_empty() {
            return Err("the design names no board".to_string());
        }
        let stores = crate::platform::Platform::stores();
        let platform = board_in(&stores, id)?.ok_or_else(|| {
            format!(
                "'{id}' is not a board in this machine's catalogue — a board is \
                 `boards/<id>.yaml`, and its `id:` is the name a design states"
            )
        })?;
        let mut blocks = crate::actors::platform_codec::capability_blocks_in(&platform, &stores)
            .unwrap_or(Value::Null);
        // **A board declares what it realizes; its chip declares what the silicon *is*.** Most boards
        // do not restate the chip's radio, and one that did would be a second source for a fact the
        // chip already states. So the chip's `capabilities:` is folded into the block here — with the
        // board's own taking precedence if it somehow states one — and a board that names no chip
        // simply contributes nothing. The chip is read from the same store list as the board: the
        // last entry is `chips/`, the one `Platform::chip_facts` reads.
        let chip_capabilities = platform
            .chip
            .as_deref()
            .map(str::trim)
            .filter(|chip| !chip.is_empty())
            .and_then(|chip| crate::platform::Platform::chip_facts_in(&stores[2], chip))
            .and_then(|chip| crate::actors::platform_codec::capability_blocks_in(&chip, &stores))
            .and_then(|chip_blocks| chip_blocks.get("capabilities").cloned());
        if let Some(chip_capabilities) = chip_capabilities {
            if !blocks.is_object() {
                blocks = Value::Object(Map::new());
            }
            if let Some(object) = blocks.as_object_mut() {
                object.entry("capabilities").or_insert(chip_capabilities);
            }
        }
        Ok(BoardFacts::from_blocks(
            &platform.id,
            platform.chip.as_deref().unwrap_or_default(),
            platform.bsp.as_deref().unwrap_or_default(),
            &blocks,
        ))
    }

    /// Every capability path the board **realizes** — `media.display`, `radio.wifi`,
    /// `timekeeping.rtc` — or one of its fitted parts **is** (`devices.audio.role`).
    ///
    /// A `realized:` value is a leaf when it holds no nested object (`display: {interface: mipi-dsi}`
    /// *is* `media.display`), which is the structure the catalogue writes; the walk stops there rather
    /// than inventing `media.display.interface` as a capability.
    fn realizes(&self, role: &str) -> bool {
        let role = role.trim();
        self.realized_paths().iter().any(|path| path == role)
            || self.device_roles().iter().any(|r| r == role)
    }

    fn realized_paths(&self) -> Vec<String> {
        let mut out = Vec::new();
        let Some(map) = self.realized.as_object() else {
            return out;
        };
        for (category, value) in map {
            walk_realized(category, value, &mut out);
        }
        out
    }

    /// The capabilities the board's fitted parts **are** — `devices: { audio: { role: media.audio } }`.
    fn device_roles(&self) -> Vec<String> {
        let mut out = Vec::new();
        for device in self.devices.values() {
            if let Some(role) = device.get("role").and_then(Value::as_str) {
                out.push(role.trim().to_string());
            }
            if let Some(roles) = device.get("roles").and_then(Value::as_array) {
                out.extend(
                    roles
                        .iter()
                        .filter_map(Value::as_str)
                        .map(|role| role.trim().to_string()),
                );
            }
        }
        out
    }

    /// The bus `name` names, as this board wires it — a `pins:` function (under either spelling), or
    /// a companion's link.
    fn bus(&self, name: &str) -> Option<BusWiring> {
        let name = name.trim();
        if let Some(function) = self.pin_function(name) {
            let pins = self.pin_value(&function)?;
            return Some(BusWiring {
                signals: pin_signals(pins),
                function,
                pins: format_pins(pins),
            });
        }
        // A companion is reached over a link of its own — SDIO on the P4 boards — and that link is
        // wiring even though it is not a `pins:` entry: the silicon it reaches is not a pin function
        // of the host.
        let companion = self
            .companions
            .iter()
            .find(|c| c.pointer("/link/bus").and_then(Value::as_str) == Some(name))?;
        let link = companion.get("link")?;
        let mut pins = format_pins(link.get("pins").unwrap_or(&Value::Null));
        if let Some(control) = link.get("control").and_then(Value::as_str) {
            pins.push_str(&format!(", control={control}"));
        }
        Some(BusWiring {
            signals: pin_signals(link.get("pins").unwrap_or(&Value::Null)),
            function: name.to_string(),
            pins,
        })
    }

    /// One `pins:` function's assignment — `i2c` flat, or `grove.a` **dotted**, because a board's
    /// port is written as a tree (`grove: { a: { i2c: [...] } }`) in the catalogue and named as one
    /// function by the design.
    fn pin_value(&self, name: &str) -> Option<&Value> {
        let mut parts = name.trim().split('.');
        let mut value = self.pins.get(parts.next()?)?;
        for part in parts {
            value = value.get(part)?;
        }
        Some(value)
    }

    /// The `pins:` function a bus name resolves to, under the catalogue's spelling.
    fn pin_function(&self, name: &str) -> Option<String> {
        let name = name.trim();
        if self.pin_value(name).is_some() {
            return Some(name.to_string());
        }
        BUS_ALIASES
            .iter()
            .find(|(written, _)| *written == name)
            .map(|(_, function)| *function)
            .filter(|function| self.pin_value(function).is_some())
            .map(str::to_string)
    }

    /// The fitted part that already answers `address` on `bus`, if any — the collision a multi-drop
    /// bus makes possible and a design cannot see.
    fn collision(&self, bus: &str, address: &str) -> Option<(String, String, String)> {
        let address = address.trim();
        if address.is_empty() {
            return None;
        }
        let function = self.pin_function(bus)?;
        for (name, device) in &self.devices {
            let device_bus = device
                .get("bus")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if self.pin_function(device_bus).as_deref() != Some(function.as_str()) {
                continue;
            }
            let fitted = device
                .get("address")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if same_address(fitted, address) {
                return Some((
                    name.clone(),
                    device
                        .get("part")
                        .and_then(Value::as_str)
                        .unwrap_or(name)
                        .to_string(),
                    fitted.trim().to_string(),
                ));
            }
        }
        None
    }

    /// Every bus the board offers, as one line a refusal can end with.
    fn bus_list(&self) -> String {
        let mut names: Vec<String> = Vec::new();
        for (key, value) in &self.pins {
            match value.as_object() {
                // A port written as a tree (`grove: { a: … }`) offers one function per leaf, named
                // the way a design names it.
                Some(port) if port.values().all(Value::is_object) => {
                    for sub in port.keys() {
                        names.push(format!("{key}.{sub}"));
                    }
                }
                _ => names.push(key.clone()),
            }
        }
        for companion in &self.companions {
            if let Some(bus) = companion.pointer("/link/bus").and_then(Value::as_str) {
                let chip = companion
                    .get("chip")
                    .and_then(Value::as_str)
                    .unwrap_or("a companion");
                names.push(format!("{bus} (to {chip})"));
            }
        }
        if names.is_empty() {
            "it declares no wiring at all".to_string()
        } else {
            names.join(", ")
        }
    }

    /// **The board's facts, rendered for a design prompt** — the same facts [`Self::load`] and
    /// [`check`] act on, as prose a compose prompt carries verbatim.
    ///
    /// A design that names `via: board` on a part, puts a device on a bus, or claims a capability the
    /// board realizes has to be written against the board's own wiring. This is that wiring, for the
    /// one reader that cannot ask the catalogue itself: a model composing from a brief. Without it the
    /// model invents a pin, an address or a bus, and the resolution refuses the design a round later —
    /// after the person had already read it. With it, every fact the prompt needs is on the page.
    ///
    /// Deterministic: the lines are sorted, so the same board renders the same block twice. The block
    /// says nothing the resolution does not already enforce — it is the input half of the same rules.
    pub fn design_block(&self) -> String {
        let mut out = format!(
            "Board `{}`: chip `{}`, BSP {}.\n",
            self.id,
            self.chip,
            match self.bsp.trim() {
                "" => "none (Spire generates its own backend)".to_string(),
                bsp => format!("`{bsp}`"),
            }
        );

        // The wiring: every bus the board offers, with the pins it puts on it.
        if self.pins.is_empty() {
            out.push_str(
                "\nWiring: this board declares no `pins:` — do not place a resource on a bus, and \
                 only name a `via: board` part whose capability is realized below.\n",
            );
        } else {
            let mut buses: Vec<String> = Vec::new();
            for (key, value) in &self.pins {
                match value.as_object() {
                    Some(port) if port.values().all(Value::is_object) => {
                        for sub in port.keys() {
                            let name = format!("{key}.{sub}");
                            if let Some(pins) = self.pin_value(&name) {
                                buses.push(format!("`{name}` ({})", format_pins(pins)));
                            }
                        }
                    }
                    _ => {
                        if let Some(pins) = self.pin_value(key) {
                            buses.push(format!("`{key}` ({})", format_pins(pins)));
                        }
                    }
                }
            }
            buses.sort();
            out.push_str(&format!(
                "\nWiring (`pins:` — a resource's `bus` is one of these names, never a pin): {}\n",
                buses.join(", ")
            ));
        }

        // The parts fitted on it: what a `via: board` resource may be.
        if !self.devices.is_empty() {
            let mut parts: Vec<String> = Vec::new();
            for (name, device) in &self.devices {
                let part = device.get("part").and_then(Value::as_str).unwrap_or(name);
                let bus = device
                    .get("bus")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let address = device
                    .get("address")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let mut roles: Vec<&str> = Vec::new();
                if let Some(role) = device.get("role").and_then(Value::as_str) {
                    roles.push(role);
                }
                if let Some(list) = device.get("roles").and_then(Value::as_array) {
                    roles.extend(list.iter().filter_map(Value::as_str));
                }
                let mut where_ = String::new();
                if !bus.is_empty() {
                    where_.push_str(&format!(" on `{bus}`"));
                }
                if !address.is_empty() {
                    where_.push_str(&format!(" at `{address}`"));
                }
                let roles = if roles.is_empty() {
                    String::new()
                } else {
                    format!(" — roles {}", roles.join(", "))
                };
                parts.push(format!("`{name}` ({part}){where_}{roles}"));
            }
            parts.sort();
            out.push_str(&format!(
                "\nFitted parts (`devices:` — a `via: board` resource is one of these): {}\n",
                parts.join("; ")
            ));
        }

        // The capabilities it realizes, as the paths a `via: board` role must match.
        let mut realized = self.realized_paths();
        realized.sort();
        realized.dedup();
        if !realized.is_empty() {
            out.push_str(&format!(
                "\nCapabilities realized (`realized:` — a `via: board` role is one of these): {}\n",
                realized.join(", ")
            ));
        }

        // The silicon itself: what the chip **is**, folded in from its own entry. Kept separate from
        // `realized` because a radio here is on-chip — reached through the SDK, not a part wired to a
        // bus — which is exactly what stops a design inventing a radio driver for hardware the
        // silicon already has.
        let mut silicon = crate::capability_vocabulary::capability_paths(&self.capabilities);
        silicon.sort();
        silicon.dedup();
        if !silicon.is_empty() {
            out.push_str(&format!(
                "\nSilicon capabilities (`capabilities:` — what the chip itself *is*; a radio here \
                 is built in, reached through the SDK rather than a part wired on a bus): {}\n",
                silicon.join(", ")
            ));
        }

        // The silicon it carries beside its chip: reached over a link, not over a `pins:` function.
        if !self.companions.is_empty() {
            let mut companions: Vec<String> = Vec::new();
            for companion in &self.companions {
                let chip = companion
                    .get("chip")
                    .and_then(Value::as_str)
                    .unwrap_or("a companion");
                let bus = companion
                    .pointer("/link/bus")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if bus.is_empty() {
                    companions.push(format!("`{chip}`"));
                } else {
                    companions.push(format!("`{chip}` over `{bus}`"));
                }
            }
            companions.sort();
            out.push_str(&format!(
                "\nCompanions (reached over their own link, not a `pins:` function): {}\n",
                companions.join("; ")
            ));
        }

        out.trim_end().to_string()
    }

    /// **The property a role depends on**, when the board's own facts contradict it.
    ///
    /// One rule, on purpose, and it is the one that reached hardware: `timekeeping.rtc` is a promise
    /// about *accuracy across power-off*, which the capability path cannot carry and a realization
    /// can. The WIFI6 board realizes an RTC (`via: esp32p4`) from the P4's internal RC32K — it drifts
    /// and it stops at power-off — so a design that expects a wall clock is refused here, naming the
    /// property, rather than discovering it as `1970-01-01` on a card.
    ///
    /// A board that states no `source` is refused for the same reason from the other side: the fact
    /// the design depends on is unstated, and an unstated fact is not one the resolution can honour.
    /// A board naming a crystal (or a part of its own) passes.
    fn property_problem(&self, resource: &str, role: &str) -> Option<String> {
        if role.trim() != "timekeeping.rtc" {
            return None;
        }
        let rtc = self.realized.pointer("/timekeeping/rtc");
        let source = rtc
            .and_then(|rtc| rtc.get("source"))
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        if !matches!(source, "" | "rc") {
            return None;
        }
        let via = rtc
            .and_then(|rtc| rtc.get("via"))
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        let what = if source.is_empty() {
            format!(
                "the board '{}' realizes an RTC and states no `source`",
                self.id
            )
        } else if via.is_empty() {
            format!(
                "the board '{}' realizes an RTC from its internal RC32K (`source: rc`)",
                self.id
            )
        } else {
            format!(
                "the board '{}' realizes an RTC from the {via}'s internal RC32K (`source: rc`)",
                self.id
            )
        };
        Some(format!(
            "the resource '{resource}' is a `timekeeping.rtc`, but {what}: it drifts, and it stops at \
             power-off, so a timestamp from it is not a wall clock. A maintained clock is a part of \
             its own — declare the RTC `via: library` (a battery-backed part the application \
             carries), or stop depending on one"
        ))
    }
}

/// Collect the capability paths of a `realized:` tree: a value that holds no nested object **is** a
/// capability (`display: {interface: mipi-dsi}`), and one that does is a category to descend into.
fn walk_realized(prefix: &str, value: &Value, out: &mut Vec<String>) {
    match value.as_object() {
        Some(map) if map.values().any(Value::is_object) => {
            for (key, child) in map {
                walk_realized(&format!("{prefix}.{key}"), child, out);
            }
        }
        Some(_) => out.push(prefix.to_string()),
        None => {}
    }
}

/// A bus's wires, one entry each — see [`PinSignal`].
///
/// The catalogue writes a bus four ways, and each is read for what it names:
///
/// * a map — `i2c: { sda: GPIO7, scl: GPIO8 }` — whose keys *are* the signals, and the common case;
/// * a pair — `i2c: [GPIO2, GPIO1]`, a Grove port, which [`PAIR_SIGNALS`] names SDA then SCL;
/// * a port's own tree — `grove: { a: { i2c: [GPIO2, GPIO1] } }` — one nesting level, where the single
///   key is the protocol and its value the pair, which is the same pair as above;
/// * the same pair under a bus's own `pins:` key — `i2c_internal: { pins: [GPIO5, GPIO6] }` — how a
///   board names the pins of a bus it does not call `i2c` (the XIAO's header), and SDA then SCL by the
///   same convention.
///
/// Anything else is a list of pins whose wires only the schematic names (an SDIO link's six lines),
/// and comes back empty: a caller that must write which GPIO is `cmd` cannot do it from a set, and a
/// wrong pin in generated code is worse than a seam left to the fill.
fn pin_signals(pins: &Value) -> Vec<PinSignal> {
    let signal = |name: &str, pin: &Value| PinSignal {
        signal: name.to_string(),
        pin: format_pins(pin),
    };
    let pair = |name: &str, pins: &[Value]| -> Vec<PinSignal> {
        match PAIR_SIGNALS.iter().find(|(protocol, _)| *protocol == name) {
            Some((_, wires)) if pins.len() == wires.len() => wires
                .iter()
                .zip(pins)
                .map(|(wire, pin)| signal(wire, pin))
                .collect(),
            _ => Vec::new(),
        }
    };
    match pins {
        Value::Object(map) => map
            .iter()
            .flat_map(|(name, value)| match value {
                // A bus written as a tree: the one key is the protocol, the value its pair — or the
                // `pins:` key, which names no protocol but is the bus's own pair
                // (`i2c_internal: { pins: [GPIO5, GPIO6] }`). `pair` refuses any other length, so a
                // set of wires stays a set whichever key it is written under.
                Value::Array(list) if map.len() == 1 => {
                    pair(if name == "pins" { "i2c" } else { name }, list)
                }
                other => vec![signal(name, other)],
            })
            .collect(),
        Value::Array(list) => pair("i2c", list),
        _ => Vec::new(),
    }
}

/// A pin assignment as one line: `sda=GPIO7, scl=GPIO8`, or a bare list for an array of pins.
fn format_pins(pins: &Value) -> String {
    fn pin(value: &Value) -> String {
        match value {
            Value::String(pin) => pin.clone(),
            // A bus written as a pair (`i2c: [GPIO2, GPIO1]`) is SDA/SCL in that order, which is how
            // the catalogue writes a Grove port — one line, both wires.
            Value::Array(pins) => pins.iter().map(pin).collect::<Vec<_>>().join("/"),
            other => other.to_string(),
        }
    }
    match pins {
        Value::Object(map) => map
            .iter()
            .map(|(name, value)| format!("{name}={}", pin(value)))
            .collect::<Vec<_>>()
            .join(", "),
        Value::Array(pins) => pins.iter().map(pin).collect::<Vec<_>>().join(", "),
        Value::String(pins) => pins.clone(),
        _ => String::new(),
    }
}

/// Whether two I²C addresses are the same device's — `0x18`, `0X18` and `18` are one address written
/// three ways.
fn same_address(a: &str, b: &str) -> bool {
    fn normalise(address: &str) -> String {
        let address = address.trim().to_ascii_lowercase();
        let address = address
            .strip_prefix("0x")
            .unwrap_or(address.as_str())
            .trim_start_matches('0');
        address.to_string()
    }
    !a.trim().is_empty() && normalise(a) == normalise(b)
}

/// One resource's **proposed wiring** — what the review shows beside the device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ResourceWiring {
    /// The resource it is for (`sen66`).
    pub resource: String,
    /// The capabilities it is declared as, so the line reads as a device rather than a name.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub roles: Vec<String>,
    /// How its code is reached (`library`, `published`).
    pub via: String,
    /// The board's `pins:` function — or the companion link — it lands on.
    pub bus: String,
    /// The assignment, `sda=GPIO7, scl=GPIO8`.
    pub pins: String,
    /// That same assignment **per wire**, for a caller that writes code from it rather than reads it —
    /// empty when the board states the bus in a structure whose wires it does not name.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub signals: Vec<PinSignal>,
    /// Its address, when it has one.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub address: String,
}

/// What the board says about a design: what does not hold, and what the wiring would be.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct BoardReport {
    /// The board the design was resolved against (empty when it named none).
    pub board: String,
    /// Whether the board was found and read. A board this machine's catalogue does not hold is a
    /// **gap in the catalogue**, not a fault in the design — the design is not refused for it, and
    /// the caller is told so rather than shown an empty report.
    pub resolved: bool,
    /// Something worth saying that is not a refusal — today, only an unresolvable board.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Every rule the design breaks against this board, in the order the resources are declared.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<String>,
    /// One entry per resource with a bus on this board, in declaration order.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub wiring: Vec<ResourceWiring>,
}

/// **The design, resolved against the board it names** — the entry point a caller wants.
///
/// Reads `spec.board.board` and loads that board. Three answers, and they are deliberately different:
///
/// * no board named, with resources declared → a problem: a resource is resolved *against* a board,
///   and there is nothing to resolve it against;
/// * a board named but not in this machine's catalogue → [`BoardReport::resolved`] is false and a
///   note says so, with **no problem**: the catalogue is a fact about this machine, not about the
///   design, and refusing a design for what a machine lacks is how a check becomes noise;
/// * a board that resolves → [`check`], which is the rules.
pub fn check_spec(spec: &ApplicationSpec) -> BoardReport {
    let id = spec.board.board.trim();
    if id.is_empty() {
        let mut report = BoardReport::default();
        if !spec.resources.is_empty() {
            report.problems.push(format!(
                "the design declares {} resource(s) but names no board — a resource is resolved \
                 against the board that would carry it (`board: {{board: <id>, chip: …, bsp: …}}`, \
                 where the id is a `boards/<id>.yaml` entry), and without one its bus, its address \
                 and its roles are checked against nothing",
                spec.resources.len()
            ));
        }
        return report;
    }
    match BoardFacts::load(id) {
        Ok(facts) => check(spec, &facts),
        Err(note) => BoardReport {
            board: id.to_string(),
            resolved: false,
            note: Some(note),
            problems: Vec::new(),
            wiring: Vec::new(),
        },
    }
}

/// **The rules**, against facts already in hand.
///
/// Pure, so the rules are tested on a board written in the test rather than on the one this machine
/// happens to hold.
pub fn check(spec: &ApplicationSpec, facts: &BoardFacts) -> BoardReport {
    let mut report = BoardReport {
        board: facts.id.clone(),
        resolved: true,
        note: None,
        problems: Vec::new(),
        wiring: Vec::new(),
    };

    for resource in &spec.resources {
        let Some(via) = resource.via else {
            // A resource with no `via` is `validate`'s refusal, not this one's.
            continue;
        };
        let name = resource.name.trim();
        match via {
            // A part **of the board**: the board's own support code reaches it, so what has to hold
            // is that the board has it — as a capability it realizes, or as a part it fits.
            ResourceVia::Board => {
                let unrealized: Vec<&str> = resource
                    .roles
                    .iter()
                    .map(|role| role.trim())
                    .filter(|role| !facts.realizes(role))
                    .collect();
                if !unrealized.is_empty() {
                    report.problems.push(format!(
                        "the resource '{name}' is `via: board`, so the board's own support code is \
                         what reaches it — but the board '{}' neither realizes nor fits {}. A part of \
                         the board is one the board has; a part it does not have is a `via: library` \
                         or `via: published` one the application brings",
                        facts.id,
                        quote_list(&unrealized)
                    ));
                    continue;
                }
                for role in &resource.roles {
                    if let Some(problem) = facts.property_problem(name, role) {
                        report.problems.push(problem);
                    }
                }
            }
            // A part the **application** drives: it lands on a bus, so the bus has to exist on this
            // board and its address has to be free.
            ResourceVia::Library | ResourceVia::Published => {
                let bus = resource.bus.trim();
                if bus.is_empty() {
                    // A busless driver is `validate`'s refusal; a published part whose registry
                    // component owns the bus is nobody's.
                    continue;
                }
                let Some(wiring) = facts.bus(bus) else {
                    report.problems.push(format!(
                        "the resource '{name}' is reached on '{bus}', but the board '{}' wires no \
                         such bus — its buses are {}. A bus the board does not have is not a pin \
                         choice: it is a part that is not there",
                        facts.id,
                        facts.bus_list()
                    ));
                    continue;
                };
                if let Some((device, part, fitted)) = facts.collision(bus, &resource.address) {
                    report.problems.push(format!(
                        "the resource '{name}' states address {} on '{bus}', which the board '{}' \
                         already holds for its `{device}` ({part}) — a bus is multi-drop, so sharing \
                         it is normal, but one address is one device: two parts answering {fitted} \
                         cannot both be reached",
                        resource.address.trim(),
                        facts.id
                    ));
                    continue;
                }
                report.wiring.push(ResourceWiring {
                    resource: name.to_string(),
                    roles: resource.roles.clone(),
                    via: via_word(via).to_string(),
                    bus: wiring.function,
                    pins: wiring.pins,
                    signals: wiring.signals,
                    address: resource.address.trim().to_string(),
                });
            }
        }
    }

    // Two resources on one address is the same collision, seen from the design's own side — the
    // board cannot see it, because neither part is fitted on it.
    for (i, first) in spec.resources.iter().enumerate() {
        for second in spec.resources.iter().skip(i + 1) {
            if first.bus.trim().is_empty()
                || first.bus.trim() != second.bus.trim()
                || !same_address(&first.address, &second.address)
            {
                continue;
            }
            report.problems.push(format!(
                "the resources '{}' and '{}' are both on '{}' at address {} — one address is one \
                 device, so the two cannot both be reached",
                first.name,
                second.name,
                first.bus.trim(),
                first.address.trim()
            ));
        }
    }

    report
}

/// How a resource's code is reached, as a person reads it.
fn via_word(via: ResourceVia) -> &'static str {
    match via {
        ResourceVia::Board => "board",
        ResourceVia::Library => "library",
        ResourceVia::Published => "published",
    }
}

/// `'a', 'b' and 'c'` — a list a refusal can be read out loud from.
fn quote_list(items: &[&str]) -> String {
    match items {
        [] => "nothing".to_string(),
        [one] => format!("'{one}'"),
        [head @ .., last] => format!(
            "{} and '{last}'",
            head.iter()
                .map(|item| format!("'{item}'"))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build::application_spec::parse_composition;

    /// The **WIFI6 board**, as its catalogue entry states it — abbreviated to the facts these tests
    /// resolve against, and written in the structure the entry is written in (so `capability_blocks`
    /// would hand back the same tree).
    ///
    /// About five wires matter here: a shared internal I²C (GPIO7/8) with the ES8311 fitted on it at
    /// `0x18`, an SDMMC slot under the function name `sd`, a radio the P4 does not have (an ESP32-C6
    /// over SDIO), and an RTC realized from the P4's own RC32K.
    fn wifi6() -> BoardFacts {
        BoardFacts::from_blocks(
            "waveshare-esp32-p4-wifi6",
            "esp32p4",
            "waveshare/esp32_p4_platform",
            &serde_json::json!({
                "realized": {
                    "media": {
                        "display": { "interface": "mipi-dsi" },
                        "audio": { "in": true, "out": true }
                    },
                    "radio": {
                        "wifi": { "via": "esp32c6" },
                        "bluetooth": { "via": "esp32c6" }
                    },
                    "timekeeping": { "rtc": { "via": "esp32p4", "source": "rc" } }
                },
                "devices": {
                    "audio": { "role": "media.audio", "part": "ES8311", "bus": "i2c", "address": "0x18" },
                    "sd": { "role": "storage.sd", "part": "microSD", "bus": "sd" }
                },
                "pins": {
                    "i2c": { "sda": "GPIO7", "scl": "GPIO8" },
                    "sd": {
                        "d0": "GPIO39", "d1": "GPIO40", "d2": "GPIO41", "d3": "GPIO42",
                        "clk": "GPIO43", "cmd": "GPIO44"
                    }
                },
                "companions": [
                    {
                        "chip": "esp32c6",
                        "role": "radio",
                        "link": {
                            "bus": "sdio",
                            "pins": ["GPIO14", "GPIO15", "GPIO16", "GPIO17", "GPIO18", "GPIO19"],
                            "control": "GPIO54"
                        }
                    }
                ]
            }),
        )
    }

    /// A design, as YAML — the minimum a composition needs to state its board and its resources.
    fn spec(resources: &str) -> ApplicationSpec {
        parse_composition(&format!(
            "framework: actors\n\
             board: {{board: waveshare-esp32-p4-wifi6, chip: esp32p4, bsp: waveshare/esp32_p4_platform}}\n\
             resources:\n{resources}\
             units: []\nwiring: []\n"
        ))
        .unwrap_or_else(|e| panic!("the fixture should parse: {e}"))
    }

    /// One wiring entry for `name`.
    fn wiring_for<'a>(report: &'a BoardReport, name: &str) -> &'a ResourceWiring {
        report
            .wiring
            .iter()
            .find(|w| w.resource == name)
            .unwrap_or_else(|| panic!("'{name}' has proposed wiring: {:?}", report.wiring))
    }

    #[test]
    fn a_part_on_the_boards_bus_resolves_to_its_pins() {
        // The live case: a SEN66 on the shared internal I²C, an SD card on the SDMMC slot, and a
        // radio the P4 does not have — every one of them answered from the board's own wiring.
        let design = spec(
            "  - {name: sen66, role: sensing.particulate, via: library, bus: i2c, address: '0x6B'}\n\
             \x20 - {name: sd_card, role: storage.sd, via: library, bus: sdmmc}\n\
             \x20 - {name: radio, role: radio.bluetooth, via: published, bus: sdio}\n",
        );
        let report = check(&design, &wifi6());
        assert!(report.problems.is_empty(), "{:?}", report.problems);
        assert!(report.resolved);

        let sen66 = wiring_for(&report, "sen66");
        assert_eq!(sen66.bus, "i2c");
        // A bus is multi-drop, so this shares GPIO7/8 with the ES8311 — which is *normal*, and the
        // address is what keeps the two apart.
        assert!(sen66.pins.contains("GPIO7"), "{}", sen66.pins);
        assert!(sen66.pins.contains("GPIO8"), "{}", sen66.pins);
        assert_eq!(sen66.address, "0x6B");

        // `sdmmc` is the protocol the design speaks; the board's own function is `sd`. Both are one
        // wire, so the alias resolves and the review names the board's spelling.
        let sd = wiring_for(&report, "sd_card");
        assert_eq!(sd.bus, "sd");
        assert!(sd.pins.contains("GPIO43"), "{}", sd.pins);

        let radio = wiring_for(&report, "radio");
        assert_eq!(radio.bus, "sdio");
        assert!(radio.pins.contains("GPIO14"), "{}", radio.pins);
        assert!(radio.pins.contains("control=GPIO54"), "{}", radio.pins);
    }
    /// **The wires are kept apart from the line they print**, because one of them becomes code.
    ///
    /// `pins` reads as a sentence for a person — `sda=GPIO7, scl=GPIO8` — and `signals` is the same
    /// assignment as data, for the caller that writes `config.sda_io_num = 7;` rather than reading a
    /// review. The two are not interchangeable: an I²C part added to a bus opened with `sda` and `scl`
    /// swapped answers nothing, and neither the compiler nor a host test notices. So the order the
    /// entry states is carried as data — and a bus whose structure names no wires says **nothing**, because
    /// a wrong pin in generated code is worse than a seam the fill is asked to close.
    #[test]
    fn a_bus_is_read_wire_by_wire_when_its_entry_names_them() {
        let design = spec(
            "  - {name: sen66, role: sensing.particulate, via: library, bus: i2c, address: '0x6B'}\n\
             \x20 - {name: sd_card, role: storage.sd, via: library, bus: sdmmc}\n\
             \x20 - {name: radio, role: radio.bluetooth, via: published, bus: sdio}\n",
        );
        let report = check(&design, &wifi6());

        // A map is read key by key, and each entry **names** its wire: the scaffold looks `sda` up by
        // name, never by position, because an object's key order is the parser's and not the file's.
        let sen66 = wiring_for(&report, "sen66");
        fn pin_of<'a>(wiring: &'a ResourceWiring, signal: &str) -> &'a str {
            wiring
                .signals
                .iter()
                .find(|s| s.signal == signal)
                .map(|s| s.pin.as_str())
                .unwrap_or_else(|| panic!("`{signal}` is among {:?}", wiring.signals))
        }
        assert_eq!(pin_of(sen66, "sda"), "GPIO7", "{:?}", sen66.signals);
        assert_eq!(pin_of(sen66, "scl"), "GPIO8", "{:?}", sen66.signals);
        assert_eq!(sen66.signals.len(), 2, "{:?}", sen66.signals);

        // A multi-wire bus the entry writes as a map is read the same way — no wire is dropped because
        // it is not I²C.
        let sd = wiring_for(&report, "sd_card");
        assert_eq!(pin_of(sd, "clk"), "GPIO43", "{:?}", sd.signals);
        assert_eq!(pin_of(sd, "cmd"), "GPIO44", "{:?}", sd.signals);

        // The radio's link is written as a bare array — six pins and a control line whose **order** the
        // catalogue does not state. That is a set, not an assignment, so it resolves to no signals at
        // all rather than to six guesses.
        let radio = wiring_for(&report, "radio");
        assert!(
            radio.signals.is_empty(),
            "an unnamed array is not a wire list: {:?}",
            radio.signals
        );
        assert!(radio.pins.contains("GPIO14"), "the prose still carries it");
    }

    /// **A pair under the bus's own `pins:` key** — how the XIAO's entry states the one I²C bus its
    /// header carries (`i2c_internal: { pins: [GPIO5, GPIO6] }`), and the structure that left every
    /// application on that board with a `TODO` where its bus should have been opened.
    ///
    /// The entry names the **bus** (`i2c_internal`) and then its wires as a pair, rather than naming a
    /// protocol whose keys *are* the signals. Read as an unknown protocol called `pins`, the pair
    /// resolved to no signals at all, so `opened_buses` had no `sda`/`scl` to write and the scaffold
    /// left the open to the fill — which is how the live `env-sensor` tree came back calling
    /// `board::open_sen66()` from a `board.hpp` that never declared it.
    ///
    /// The pair is SDA then SCL by the catalogue's own convention, the same order [`format_pins`]
    /// documents for a bare `i2c: [GPIO2, GPIO1]`, and `pair` still refuses any other length — so the
    /// six-line SDIO link above stays a set under this rule too.
    #[test]
    fn a_bus_whose_entry_wraps_its_pair_in_pins_is_read_sda_then_scl() {
        let board = BoardFacts::from_blocks(
            "xiao-esp32s3",
            "esp32s3",
            "",
            &serde_json::json!({
                "realized": { "io": { "buses": { "i2c": 1 } } },
                "devices": {},
                "pins": {
                    "led": { "pin": "GPIO21" },
                    "i2c_internal": { "pins": ["GPIO5", "GPIO6"] },
                    "spi": { "sck": "GPIO7", "miso": "GPIO8", "mosi": "GPIO9" }
                }
            }),
        );
        let design = parse_composition(
            "framework: actors\n\
             board: {board: xiao-esp32s3, chip: esp32s3, bsp: ''}\n\
             resources:\n\
             \x20 - {name: sen66, role: sensing.particulate, via: library, bus: i2c_internal, address: '0x6B'}\n\
             units: []\nwiring: []\n",
        )
        .expect("the fixture should parse");
        let report = check(&design, &board);
        assert!(report.problems.is_empty(), "{:?}", report.problems);
        assert!(report.resolved);

        let sen66 = wiring_for(&report, "sen66");
        assert_eq!(sen66.bus, "i2c_internal");
        let pin_of = |signal: &str| -> &str {
            sen66
                .signals
                .iter()
                .find(|stated| stated.signal == signal)
                .unwrap_or_else(|| panic!("`{signal}` is among {:?}", sen66.signals))
                .pin
                .as_str()
        };
        assert_eq!(pin_of("sda"), "GPIO5", "SDA is the first pin of the pair");
        assert_eq!(pin_of("scl"), "GPIO6", "SCL is the second");
        assert_eq!(sen66.signals.len(), 2, "{:?}", sen66.signals);
        // The line a person reads keeps the entry's own spelling, wrapped key and all.
        assert_eq!(sen66.pins, "pins=GPIO5/GPIO6");
    }

    #[test]
    fn an_rtc_the_board_keeps_on_its_rc_oscillator_is_refused() {
        // The role exists and the *property* does not: the capability is there, the promise behind it
        // is not. This is the one refusal that needs a property, and it names it.
        let design = spec("  - {name: rtc, role: timekeeping.rtc, via: board}\n");
        let report = check(&design, &wifi6());

        assert_eq!(report.problems.len(), 1, "{:?}", report.problems);
        let problem = &report.problems[0];
        assert!(problem.contains("'rtc'"), "{problem}");
        assert!(problem.contains("timekeeping.rtc"), "{problem}");
        assert!(problem.contains("source: rc"), "{problem}");
        assert!(problem.contains("stops at power-off"), "{problem}");
        // ... and it says what to do about it, because "refused" on its own is not a design decision.
        assert!(problem.contains("via: library"), "{problem}");
    }

    #[test]
    fn an_rtc_the_board_keeps_on_a_crystal_is_accepted() {
        let facts = BoardFacts::from_blocks(
            "a-board-with-a-crystal",
            "esp32p4",
            "",
            &serde_json::json!({
                "realized": {
                    "timekeeping": { "rtc": { "via": "esp32p4", "source": "xtal32k" } }
                }
            }),
        );
        let design = spec("  - {name: rtc, role: timekeeping.rtc, via: board}\n");
        let report = check(&design, &facts);
        assert!(report.problems.is_empty(), "{:?}", report.problems);
    }

    #[test]
    fn a_bus_the_board_does_not_wire_is_refused() {
        // A Grove port on a P4 board, which has none — the bus is not a pin choice, it is a part
        // that is not there, and the refusal lists what the board does offer.
        let design = spec("  - {name: co2, role: sensing.co2, via: library, bus: grove.a}\n");
        let report = check(&design, &wifi6());

        assert_eq!(report.problems.len(), 1, "{:?}", report.problems);
        let problem = &report.problems[0];
        assert!(problem.contains("'grove.a'"), "{problem}");
        assert!(problem.contains("wires no such bus"), "{problem}");
        assert!(problem.contains("i2c"), "{problem}");
        assert!(problem.contains("sdio (to esp32c6)"), "{problem}");
        assert!(
            report.wiring.is_empty(),
            "nothing is proposed for a bus that is absent"
        );
    }

    #[test]
    fn an_address_the_boards_own_part_holds_is_refused() {
        // The bus exists and the two parts share the address, not the bus — a collision the design
        // cannot see and the board shows.
        let design =
            spec("  - {name: codec, role: media.audio, via: library, bus: i2c, address: '0x18'}\n");
        let report = check(&design, &wifi6());

        assert_eq!(report.problems.len(), 1, "{:?}", report.problems);
        let problem = &report.problems[0];
        assert!(problem.contains("0x18"), "{problem}");
        assert!(problem.contains("ES8311"), "the part is named: {problem}");
        assert!(problem.contains("audio"), "and so is its name: {problem}");
    }
    #[test]
    fn two_resources_on_one_address_are_refused() {
        // Neither part is fitted on the board, so only the design can see this one.
        let design = spec(
            "  - {name: sen66, role: sensing.particulate, via: library, bus: i2c, address: '0x6B'}\n\
             \x20 - {name: co2, role: sensing.co2, via: library, bus: i2c, address: '0x6b'}\n",
        );
        let report = check(&design, &wifi6());

        assert_eq!(report.problems.len(), 1, "{:?}", report.problems);
        let problem = &report.problems[0];
        assert!(problem.contains("'sen66' and 'co2'"), "{problem}");
        assert!(problem.contains("one address is one device"), "{problem}");
    }

    #[test]
    fn a_part_of_the_board_it_does_not_realize_is_refused() {
        let design = spec("  - {name: battery, role: power.battery, via: board}\n");
        let report = check(&design, &wifi6());

        assert_eq!(report.problems.len(), 1, "{:?}", report.problems);
        let problem = &report.problems[0];
        assert!(problem.contains("'battery'"), "{problem}");
        assert!(problem.contains("power.battery"), "{problem}");
        assert!(problem.contains("neither realizes nor fits"), "{problem}");
    }

    #[test]
    fn a_design_with_resources_and_no_board_is_refused() {
        // The whole point of the field: with no board there is nothing to resolve against, and a
        // design that says "a sensor on i2c" has not said which i2c.
        let design = parse_composition(
            "framework: actors\nboard: {chip: esp32p4}\n\
             resources:\n  - {name: co2, role: sensing.co2, via: library, bus: i2c}\n\
             units: []\nwiring: []\n",
        )
        .expect("it parses");
        let report = check_spec(&design);

        assert_eq!(report.problems.len(), 1, "{:?}", report.problems);
        assert!(
            report.problems[0].contains("names no board"),
            "{:?}",
            report.problems
        );
    }

    #[test]
    fn a_design_with_no_resources_needs_no_board() {
        // A composition of pure code reaches no hardware, so it depends on no wiring and is complete
        // without a board. The rule is about resources, not about tidiness.
        let design =
            parse_composition("framework: actors\nboard: {chip: esp32c3}\nunits: []\nwiring: []\n")
                .expect("it parses");
        let report = check_spec(&design);
        assert!(report.problems.is_empty(), "{:?}", report.problems);
    }

    #[test]
    fn a_board_this_machine_does_not_have_is_a_note_not_a_refusal() {
        // A catalogue is a fact about the machine, not about the design: refusing a design for a
        // board this machine has not got would make the check noise on every other machine.
        let design = parse_composition(
            "framework: actors\nboard: {board: no-such-board-anywhere, chip: esp32p4}\n\
             resources:\n  - {name: co2, role: sensing.co2, via: library, bus: i2c}\n\
             units: []\nwiring: []\n",
        )
        .expect("it parses");
        let report = check_spec(&design);

        assert!(!report.resolved);
        assert!(report.problems.is_empty(), "{:?}", report.problems);
        assert!(
            report
                .note
                .as_deref()
                .unwrap_or_default()
                .contains("no-such-board-anywhere"),
            "{:?}",
            report.note
        );
    }

    #[test]
    fn a_dotted_port_function_resolves_to_its_pair() {
        // The CoreS3 writes its Grove port as a tree (`grove: { a: { i2c: [GPIO2, GPIO1] } }`) and a
        // design names the function `grove.a` — one wire, two spellings of the path.
        let facts = BoardFacts::from_blocks(
            "a-board-with-a-port",
            "esp32s3",
            "",
            &serde_json::json!({
                "pins": {
                    "i2c_internal": { "sda": "GPIO12", "scl": "GPIO11" },
                    "grove": { "a": { "i2c": ["GPIO2", "GPIO1"] } }
                }
            }),
        );
        let design =
            spec("  - {name: sps30, role: sensing.particulate, via: library, bus: grove.a}\n");
        let report = check(&design, &facts);

        assert!(report.problems.is_empty(), "{:?}", report.problems);
        let wiring = wiring_for(&report, "sps30");
        assert_eq!(wiring.bus, "grove.a");
        assert!(wiring.pins.contains("GPIO2"), "{}", wiring.pins);
        assert!(wiring.pins.contains("GPIO1"), "{}", wiring.pins);
    }

    /// **The live case**, against the catalogue this machine actually holds: the SEN66 reader's own
    /// composition, resolved against the ESP32-P4-WIFI6 board it names.
    ///
    /// Ignored by default because it reads outside the target directory — the board catalogue is
    /// `~/.spire/<app>/boards/`, and the composition is the application's own file — which is the
    /// caller's decision rather than a test's. `SPIRE_APP_NAME` is needed because a test binary has no
    /// application name of its own and would otherwise read `~/.spire/spire/`:
    ///
    /// ```sh
    /// SPIRE_APP_NAME=spire-esp32 cargo test -p spire-esp32 --lib board_compat -- --ignored --nocapture
    /// ```
    #[test]
    #[ignore = "reads ~/.spire/<app>/boards and sen66-reader/composition.spire off this machine"]
    fn the_sen66_reader_on_the_wifi6_board() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../sen66-reader/composition.spire");
        let Ok(text) = std::fs::read_to_string(&path) else {
            eprintln!("skipped: {} is not readable", path.display());
            return;
        };
        let design = parse_composition(&text).expect("the SEN66 reader's composition parses");
        let report = check_spec(&design);

        println!("board:  {} (resolved: {})", report.board, report.resolved);
        for wiring in &report.wiring {
            println!(
                "wiring: {} on {} ({}){}",
                wiring.resource,
                wiring.bus,
                wiring.pins,
                if wiring.address.is_empty() {
                    String::new()
                } else {
                    format!(" at {}", wiring.address)
                }
            );
        }
        for problem in &report.problems {
            println!("refused: {problem}");
        }

        assert!(report.resolved, "{:?}", report.note);
        // Nothing is refused: the clock keeps its own time (no RTC resource, so no RC-clock claim), and
        // the sensor, the card and the companion radio all resolve against the board.
        assert!(report.problems.is_empty(), "{:?}", report.problems);
        // The wiring that resolves: the sensor, the card and the companion radio.
        for name in ["sen66", "sd_card", "radio"] {
            wiring_for(&report, name);
        }
        assert_eq!(wiring_for(&report, "sen66").address, "0x6B");
    }

    /// The chip's own capabilities are rendered **separately** from the board's `realized:` — the line
    /// that tells a design the radio is on the silicon already, so it neither invents a driver for it
    /// nor claims the board realizes a capability it only inherits.
    #[test]
    fn the_design_block_names_the_silicons_own_capabilities() {
        let facts = BoardFacts::from_blocks(
            "xiao-esp32s3",
            "esp32s3",
            "",
            &serde_json::json!({
                "pins": { "i2c": { "sda": "GPIO5", "scl": "GPIO6" } },
                "capabilities": {
                    "radio": {
                        "wifi": { "standard": "802.11bgn" },
                        "bluetooth": { "version": 5, "le": true }
                    }
                }
            }),
        );
        let block = facts.design_block();
        assert!(
            block.contains("Silicon capabilities"),
            "the silicon line is rendered:\n{block}"
        );
        assert!(block.contains("radio.bluetooth"), "{block}");
        assert!(block.contains("radio.wifi"), "{block}");
        assert!(
            block.contains("reached through the SDK rather than a part wired on a bus"),
            "the line says a radio is not a part on a bus:\n{block}"
        );

        // A board with no chip capabilities renders no such line, rather than an empty heading.
        let bare = BoardFacts::from_blocks("bare", "esp32", "", &serde_json::json!({ "pins": {} }));
        assert!(
            !bare.design_block().contains("Silicon capabilities"),
            "nothing to state, so nothing is said"
        );
    }
}
