// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! **One table of component prose, for every project the tree describes** — the retrospective specs.
//!
//! A component that predates the graph still has to be editable, and a spec implied from
//! `CMakeLists.txt` alone carries a name and a kind: a fill asked to write from that learns nothing it
//! could not have guessed. So the prose a person already wrote — the header's module doc, the
//! invariants its bytes keep, the capability paths its job names — is stated here once, and
//! [`spec_from_row`] turns a row into the spec the graph stores.
//!
//! # A table is a fallback, not an authority
//!
//! The tree is what a spec is checked against, and `SPIRE.component.yaml` is what the graph renders:
//! this table is read only where **neither** says anything yet (`idf_component_backfill`), and the
//! shipped-spec test checks the copies that were produced from it. A row that disagrees with a
//! component's manifest is refused by `check_kind` before anything is stored, because the manifest
//! decided the skeleton and this table never did.
//!
//! # One table, every project
//!
//! The table also describes an application's own units — the actors and message header of
//! `sen66-reader` — so the same run can give a library **and** an application the contracts their
//! trees already imply. No project has every row: `spire-idf` ships neither `sen66` nor `ble`, and an
//! application has none of the library's drivers. A row whose `components/<name>` directory is absent
//! is another project's and is skipped ([`row_is_here`]) rather than written — minting a spec for a
//! component the tree does not have would put a contract in the graph for code that is not there.
//!
//! The device states a **part and a bus, never an address**: every driver's header says the bus, the
//! address and the pins are the board's — the constructor is handed a handle, and the address belongs
//! to the application's composition, not to the component library.

use std::path::Path;

use super::component_spec::{ComponentDevice, ComponentSpec, FactRef};
use crate::build::idf_projects::{ident_of, ComponentKind};
/// The corpus the `facts` references point into.
const DEVICE_FACTS: &str = "device-facts";

/// One component, as the tree states it.
pub struct Row {
    /// The directory name and the identifier the spec keys on.
    pub name: &'static str,
    pub kind: ComponentKind,
    /// The header's own statement of what the part is, lifted verbatim (minus its emphasis).
    pub description: &'static str,
    /// `Some` only for a driver: the bus its own `_bus.hpp` includes.
    pub bus: Option<&'static str>,
    /// The capability paths its job names, from `schema/capabilities.yaml`.
    pub provides: &'static [&'static str],
    /// The properties that must hold regardless of how it is written (the spec's `invariants`).
    pub invariants: &'static [&'static str],
    /// The `device-facts` document its code is written from, when there is one.
    pub fact: Option<&'static str>,
}

pub const ROWS: &[Row] = &[
    // ── drivers ───────────────────────────────────────────────────────────────────────────────
    Row {
        name: "axp2101",
        kind: ComponentKind::Driver,
        description: "An AXP2101 power-management IC: the rails, the charging and the battery gauge, over I2C.",
        bus: Some("i2c"),
        provides: &["power.pmu"],
        fact: Some("axp2101.md"),
        invariants: &["it owns its bus handle and takes no board facts — pins, ports and the address are the application's", "it reaches the bus through bus_write / bus_read / bus_write_read and nothing else", "it reports failure by returning false, never by logging", "it reads only: the power tree — what gets written — is the board's"],
    },
    Row {
        name: "bm8563",
        kind: ComponentKind::Driver,
        description: "A BM8563 real-time clock: a battery-backed wall clock, over I2C.",
        bus: Some("i2c"),
        provides: &["timekeeping.rtc"],
        fact: Some("bm8563.md"),
        invariants: &["it owns its bus handle and takes no board facts — pins, ports and the address are the application's", "it reaches the bus through bus_write / bus_read / bus_write_read and nothing else", "it reports failure by returning false, never by logging", "a time that cannot be trusted is not a time: the voltage-low flag makes now() return false", "the clock is read and written as one seven-register frame, not register by register"],
    },
    Row {
        name: "bmi270",
        kind: ComponentKind::Driver,
        description: "A BMI270 inertial measurement unit: three axes of acceleration, three of rotation and its own temperature, over I2C.",
        bus: Some("i2c"),
        provides: &["sensing.imu"],
        fact: Some("bmi270.md"),
        invariants: &["it owns its bus handle and takes no board facts — pins, ports and the address are the application's", "it reaches the bus through bus_write / bus_read / bus_write_read and nothing else", "it reports failure by returning false, never by logging", "it reads the range registers rather than assuming the reset default; an unknown range is a failure", "the counts are signed, two's-complement words"],
    },
    Row {
        name: "ft6336",
        kind: ComponentKind::Driver,
        description: "A FocalTech FT6336 capacitive touch controller: one touch point, read register by register over I2C.",
        bus: Some("i2c"),
        provides: &["media.touch"],
        fact: Some("ft6336.md"),
        invariants: &["it owns its bus handle and takes no board facts — pins, ports and the address are the application's", "it reaches the bus through bus_write / bus_read / bus_write_read and nothing else", "it reports failure by returning false, never by logging", "status 0 is a successful read with no finger, not a failure", "a coordinate is twelve bits, high nibble first"],
    },
    Row {
        name: "ili9342",
        kind: ComponentKind::Driver,
        description: "An ILI9342 panel controller: the CoreS3's 320x240 IPS, driven over SPI command by command.",
        bus: Some("spi"),
        provides: &["media.display"],
        fact: Some("ili9342.md"),
        invariants: &["it owns its bus handle and takes no board facts — the reset line, the data/command line, the backlight and the clock are the board's", "it reaches the panel through bus_command / bus_data / bus_delay_ms and nothing else", "it reports failure by returning false, never by logging", "the panel's facts — geometry, revision, colour order, the frame it is left in — live in the header"],
    },
    Row {
        name: "sen66",
        kind: ComponentKind::Driver,
        description: "A Sensirion SEN66 environmental sensor: PM1.0, PM2.5, PM4.0 and PM10, temperature, humidity, VOC and NOx indexes, and CO2, read by command over I2C.",
        bus: Some("i2c"),
        provides: &["sensing.particulate", "sensing.temperature", "sensing.humidity", "sensing.co2", "sensing.voc", "sensing.nox"],
        fact: Some("sen66.md"),
        invariants: &["it owns its bus handle and takes no board facts — pins, ports and the address are the application's", "it reaches the bus through bus_write / bus_read / bus_write_read and nothing else", "it reports failure by returning false, never by logging", "a sample is produced on the part's clock, not the caller's", "a reply whose CRC-8 disagrees is a failed reading, not a value", "one read returns all nine values — the device sends them together, and half a sample is not a sample"],
    },
    Row {
        name: "sht20",
        kind: ComponentKind::Driver,
        description: "A Sensirion SHT20 humidity-and-temperature sensor, read by command over I2C.",
        bus: Some("i2c"),
        provides: &["sensing.temperature", "sensing.humidity"],
        fact: Some("sht20.md"),
        invariants: &["it owns its bus handle and takes no board facts — pins, ports and the address are the application's", "it reaches the bus through bus_write / bus_read / bus_write_read and nothing else", "it reports failure by returning false, never by logging", "a reply whose CRC-8 disagrees is a failed reading, not a value", "a measurement is the sensor's hold-master mode — one bus_write_read (0xE3 / 0xE5) per reading, and nothing in this driver waits"],
    },
    Row {
        name: "sps30",
        kind: ComponentKind::Driver,
        description: "A Sensirion SPS30 particulate-matter sensor: PM1.0, PM2.5, PM4.0 and PM10, read by command over I2C.",
        bus: Some("i2c"),
        provides: &["sensing.particulate"],
        fact: Some("sps30.md"),
        invariants: &["it owns its bus handle and takes no board facts — pins, ports and the address are the application's", "it reaches the bus through bus_write / bus_read / bus_write_read and nothing else", "it reports failure by returning false, never by logging", "a sample is produced on the part's clock, not the caller's", "a reply whose CRC-8 disagrees is a failed reading, not a value"],
    },
    Row {
        name: "st7789",
        kind: ComponentKind::Driver,
        // The header's own module doc is still the scaffold's fill prompt, so this is taken from the
        // part's facts document rather than invented — and the header's `kWidth`/`kHeight` say the
        // same thing. A spec with no description asks the model to work from invariants alone.
        description: "An ST7789 panel controller: a 240x320 portrait IPS, driven over SPI command by command.",
        bus: Some("spi"),
        provides: &["media.display"],
        fact: Some("st7789.md"),
        invariants: &["it owns its bus handle and takes no board facts — the reset line, the data/command line, the backlight and the clock are the board's", "it reaches the panel through bus_command / bus_data / bus_delay_ms and nothing else", "it reports failure by returning false, never by logging", "the panel's facts — geometry and colour order — live in the header"],
    },
    Row {
        name: "veml7700",
        kind: ComponentKind::Driver,
        description: "A Vishay VEML7700 ambient-light sensor: the raw 16-bit ALS count, unscaled, over I2C.",
        bus: Some("i2c"),
        provides: &["sensing.light"],
        fact: Some("veml7700.md"),
        invariants: &["it owns its bus handle and takes no board facts — pins, ports and the address are the application's", "it reaches the bus through bus_write / bus_read / bus_write_read and nothing else", "it reports failure by returning false, never by logging", "a failed exchange returns false, never a count of 0, because zero is a legitimate ALS count", "no lux conversion and no gain, integration-time, power-mode or interrupt configuration: the part is read at its power-on defaults", "a read never puts the part into shutdown as a side effect"],
    },
    // ── libraries ─────────────────────────────────────────────────────────────────────────────
    Row {
        name: "actors",
        kind: ComponentKind::Library,
        description: "A classical actor: a mailbox, a task of its own and on_message.",
        bus: None,
        provides: &[],
        fact: None,
        invariants: &[],
    },
    Row {
        name: "ble",
        kind: ComponentKind::Library,
        description: "A BLE GATT peripheral: it maps characteristic UUIDs to stack handles, routes a peer's write to the characteristic that owns it, and publishes values as notifications.",
        bus: None,
        provides: &["radio.bluetooth"],
        fact: None,
        invariants: &[
            "it owns no radio, no pins and no board facts — the stack beneath the host is the application's",
            "it reaches the stack through Host (ble_host.hpp) and nothing else, so the model runs faked on a host",
            "the model in ble.cpp knows neither nimBLE nor FreeRTOS; only ble_nimble.cpp does, and only for a chip",
            "a characteristic's value is opaque bytes here — FlatBuffers typing is ble_flatbuffers.hpp, an application's choice",
            "it reports failure by returning false, never by logging",
            "a peer's write is routed to the one characteristic that owns its uuid, and to no other",
            "add_service and add_characteristic record; the stack comes up once in start(), because nimBLE requires the whole GATT table up front",
        ],
    },
    Row {
        name: "lvgl_display",
        kind: ComponentKind::Library,
        description: "The LVGL surface: one lv_display, the draw buffer LVGL renders into, and the flush callback that hands each changed rectangle to a pixel sink.",
        bus: None,
        provides: &[],
        fact: None,
        invariants: &[],
    },
    Row {
        name: "ramen",
        kind: ComponentKind::Library,
        description: "RAMEN: a compact single-header C++20 message-passing framework for hard real-time embedded systems.",
        bus: None,
        provides: &[],
        fact: None,
        invariants: &[],
    },
    Row {
        name: "rolling_average",
        kind: ComponentKind::Library,
        description: "A sliding-window average of float samples, over storage the caller owns.",
        bus: None,
        provides: &[],
        fact: None,
        invariants: &[],
    },
    Row {
        name: "toolkit",
        kind: ComponentKind::Library,
        description: "One loop on a FreeRTOS task of its own, and the one logging seam: the seam both application frameworks stand on.",
        bus: None,
        provides: &[],
        fact: None,
        invariants: &[],
    },
    // ── an application's own units (sen66-reader) ─────────────────────────────────────────────
    //
    // These five are the *application's* components, not the library's: four actors and the
    // message header they share. They name no device and stand on no `device-facts` document —
    // the part behind one of them (`sen66`, `sd_card`, `ble`) is a library component, and the bus,
    // the address and the pins are the application's, supplied by `main/`. The prose is the
    // header's own module doc, which is where the design already said what each unit is.
    Row {
        name: "messages",
        kind: ComponentKind::Library,
        description: "The composition's shared message types — the one header every unit of the application includes: the plain-data structs that cross an edge, and the per-actor message-sets that name them.",
        bus: None,
        provides: &[],
        fact: None,
        invariants: &[
            "plain data only: no heap, no ownership and no virtual anything, because an actor's message is copied into a mailbox",
            "a message-set is a std::variant of its kinds, so an actor is still one on_message that dispatches on which kind arrived",
            "a sender posts one kind, never the set — the set is the boundary written down where both sides can see it",
            "it names no framework and REQUIRES none: a message is plain data, and nothing in it needs one",
        ],
    },
    Row {
        name: "clock",
        kind: ComponentKind::Actor,
        description: "The clock: it owns the RTC, fires on the read interval and sends each `Tick` with the time it read.",
        bus: None,
        provides: &[],
        fact: None,
        invariants: &[
            "it owns the RTC and is the one writer of it — no other unit reads a clock of its own",
            "a tick is a fire, and a fire is a message: the timer's callback posts a Tick and returns, and the RTC is read on the actor's own task",
            "a clock the part cannot vouch for still fires — a Tick with time_valid false, never a withheld tick that would turn a dead clock into a silent sensor",
            "the part it wraps stays framework-agnostic: Rtc is a seam that knows no task, no mailbox and no message",
        ],
    },
    Row {
        name: "hub",
        kind: ComponentKind::Actor,
        description: "The hub: the BLE link and the recording state machine — it publishes each `Sample` and every `StorageStatus` to the phone, and turns a Control, Config or Time write into exactly one command for the unit that owns the device.",
        bus: None,
        provides: &[],
        fact: None,
        invariants: &[
            "the wire contract is the composition's: the service and its characteristics come from network.ble in composition.spire, and the GATT table this class registers is asserted against those strings",
            "a write is decoded on the stack's task and decided on the actor's — the host's callback posts the message and returns",
            "the state the design named is not copied: the link is the peripheral's, the recording state the recorder's, the last result published the moment it arrives; only \"is sensing on\" is this actor's to hold",
            "a confirmed command is answered with the Ack it receives back, so a refusal reaches the phone as an answer rather than a silence",
        ],
    },
    Row {
        name: "sensor",
        kind: ComponentKind::Actor,
        description: "The sensor: it owns the SEN66 — a `Tick` makes it read the nine values the part returns together and post one `Sample` to the recorder and to the hub, and measurement follows the hub's state machine.",
        bus: None,
        provides: &[],
        fact: None,
        invariants: &[
            "it owns the SEN66; the last reading stays on the device, so no second copy of it is kept here",
            "a tick is not a promise of a sample: data_ready() false posts nothing, and a frame whose checksums disagree is no sample either",
            "a tick while measurement is off reads nothing — it does not even ask the part whether a sample is waiting",
            "hub is resolved by name in init(), because two actors that must reach each other cannot both be constructed with the other's ref; a name that does not resolve refuses the start",
        ],
    },
    Row {
        name: "storage",
        kind: ComponentKind::Actor,
        description: "The recorder: it owns the SD card and the open session file — it appends each `Sample` as a fixed binary record with a flush per write, and posts the card's condition as `StorageStatus`.",
        bus: None,
        provides: &[],
        fact: None,
        invariants: &[
            "the open session file and the sample count are not stored twice: the file is the card's, and the count is derived from its size on demand",
            "the record is the message: one Sample is written as sizeof(messages::Sample) bytes verbatim, with no sidecar header and no field-by-field marshalling",
            "StartSession is refused — with the refusal posted back as an Ack — when the card is absent or full, and a session interrupted by power loss is sealed on the next boot rather than left open",
            "hub is resolved by name in init(), because the two reference each other; a name that does not resolve refuses the start",
        ],
    },
];

/// Every row this build knows, in the order they are written.
pub fn rows() -> &'static [Row] {
    ROWS
}

/// The row for `name`, when this build has one.
///
/// `None` is not a failure: a component the table does not describe is one the tree alone is enough
/// for, and its spec is implied from its own manifest.
pub fn row_for(name: &str) -> Option<&'static Row> {
    let ident = ident_of(name);
    ROWS.iter().find(|row| row.name == ident)
}

/// Turn a row into the spec the graph stores. A driver's `part` is its own name: every driver here
/// is looked up in `device-facts` by exactly the word its directory uses.
pub fn spec_from_row(row: &Row) -> ComponentSpec {
    let mut spec = ComponentSpec::new(row.name, row.kind);
    spec.description = row.description.to_string();
    spec.device = row.bus.map(|bus| ComponentDevice {
        part: row.name.to_string(),
        bus: bus.to_string(),
        address: None,
    });
    spec.provides = row.provides.iter().map(|path| path.to_string()).collect();
    spec.invariants = row.invariants.iter().map(|i| i.to_string()).collect();
    spec.facts = row
        .fact
        .map(|source| FactRef {
            corpus: DEVICE_FACTS.to_string(),
            source: source.to_string(),
        })
        .into_iter()
        .collect();
    spec
}

/// Whether this project actually has the component a row names.
///
/// One table serves every project the tree describes — the vendored library, `spire-idf`, and an
/// application such as `sen66-reader` — and no project has every row: `spire-idf` ships neither
/// `sen66` nor `ble`, and an application has none of the library's drivers. A row whose directory
/// is absent is another project's, and running it here would mint a spec (and a rendered
/// `SPIRE.component.yaml`) for a component this project does not have — the graph would claim a
/// contract for code that is not in the tree.
pub fn row_is_here(root: &Path, row: &Row) -> bool {
    root.join("components").join(row.name).is_dir()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::subsystems::project::component_persist::check_kind;
    use crate::subsystems::project::component_provenance::provenance_problems;

    /// The tree this crate ships: the vendored `idf/`, two directories above the crate.
    fn idf_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("idf")
    }

    /// A row is keyed by its identifier, so a name this table spells differently from the directory
    /// it describes would silently describe nothing — and two rows for one name would mean the
    /// second never describes anything at all.
    ///
    /// The table is also written the way it is read: one section per kind — the library's drivers,
    /// its libraries, then an application's own units — and a kind may not come back once another
    /// has started, because a row in the wrong section is a row somebody will not find.
    #[test]
    fn every_row_is_named_the_way_its_component_is() {
        let mut names: Vec<&str> = Vec::new();
        let mut previous: Option<&Row> = None;
        for row in rows() {
            assert_eq!(
                ident_of(row.name),
                row.name,
                "`{}` is not the identifier its own component directory has",
                row.name
            );
            if let Some(previous) = previous {
                assert!(
                    section(previous.kind) <= section(row.kind),
                    "`{}` is a {} row after the {} section began — the table is one section per kind",
                    row.name,
                    row.kind.as_str(),
                    previous.kind.as_str()
                );
            }
            names.push(row.name);
            previous = Some(row);
        }

        let mut unique = names.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(
            unique.len(),
            names.len(),
            "two rows describe one component: {names:?}"
        );
    }

    /// Where a kind's rows sit in the table.
    fn section(kind: ComponentKind) -> u8 {
        match kind {
            ComponentKind::Driver => 0,
            ComponentKind::Library => 1,
            // An application's own units come last: they describe a composition, not the library,
            // and a project may have none of them.
            ComponentKind::Actor | ComponentKind::Stage => 2,
        }
    }

    /// The prose is the whole point of the table, so the shape it is written in is checked rather
    /// than trusted: a description that runs on for a paragraph, or a driver that names no bus, is a
    /// spec that reads as if it were the tree's own when it is one person's recollection.
    #[test]
    fn every_row_states_the_shape_its_kind_allows() {
        for row in rows() {
            assert!(
                row.description.starts_with(char::is_uppercase),
                "{}: a description is a sentence, and a sentence starts with a capital",
                row.name
            );
            assert!(
                row.description.ends_with('.'),
                "{}: a description ends where its sentence does",
                row.name
            );
            assert!(
                !row.description.contains("  ") && !row.description.contains('\n'),
                "{}: a description is one paragraph on one line",
                row.name
            );

            match row.kind {
                ComponentKind::Driver => {
                    let bus = row.bus.unwrap_or_default();
                    assert!(
                        !bus.is_empty(),
                        "{}: a driver states the bus its own header includes",
                        row.name
                    );
                    // The part is the row's own name, so the document it stands on is named for it:
                    // `provenance_problems` refuses any other page in `device-facts`.
                    let own = format!("{}.md", row.name);
                    assert_eq!(
                        row.fact,
                        Some(own.as_str()),
                        "{}: a driver stands on exactly its own device-facts document",
                        row.name
                    );
                    assert!(
                        !row.invariants.is_empty(),
                        "{}: a driver's invariants are the promises its bytes keep",
                        row.name
                    );
                }
                _ => {
                    assert!(
                        row.bus.is_none(),
                        "{}: only a driver names a bus — a library's bus is its caller's",
                        row.name
                    );
                    assert!(
                        row.fact.is_none(),
                        "{}: only a driver stands on a device-facts document",
                        row.name
                    );
                }
            }

            for path in row.provides {
                assert!(
                    path.contains('.'),
                    "{}: `{path}` is a capability path, not a bare word",
                    row.name
                );
            }
        }
    }

    /// The rows this project actually has are checked against the tree they describe, by the same
    /// two questions the app asks: does the manifest agree, and is the provenance the part's own.
    /// A row for another project is skipped — `row_is_here` is what makes one table serve them all.
    #[test]
    fn every_row_here_passes_the_check_the_shipped_specs_pass() {
        let root = idf_root();
        let mut checked = 0usize;
        for row in rows() {
            if !row_is_here(&root, row) {
                continue;
            }
            checked += 1;
            let spec = spec_from_row(row);
            check_kind(&root, &spec).unwrap_or_else(|e| panic!("{}: {e}", row.name));
            let problems = provenance_problems(&root, &spec);
            assert!(problems.is_empty(), "{}: {problems:?}", row.name);
        }
        assert!(
            checked > 0,
            "not one row is in {} — this table is not describing this tree",
            root.display()
        );
    }
}
