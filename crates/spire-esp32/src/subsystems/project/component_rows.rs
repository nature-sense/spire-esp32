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
//! Its [`Row::requirements`] are the exception, and deliberately so: what the *build* must be told —
//! the `sdkconfig` lines, the host seam, a host test's include root — is read from here **ahead of**
//! the graph, by the phase that writes `sdkconfig.defaults`. The graph holds the same three facts,
//! because [`spec_from_row`] projects them and a spec can state them (so `ble`'s copy carries them
//! beside the code), and a record of a component this table does not describe is where that
//! component's requirement comes from — [`stated_requirements`] states the rule: the row is authority
//! exactly where the catalogue speaks, the record where it is the only speaker. The scaffold itself
//! reads neither store nor graph: the caller that holds the graph's handle resolves the records and
//! hands them over, so a build step still never opens a library's store to answer a question a row
//! answers.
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

use super::component_spec::{ComponentDevice, ComponentSeam, ComponentSpec, FactRef};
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
    /// The capability paths its job names, from `capabilities.yaml` — the grammar embedded from
    /// `spire-core` plus whatever the app's overlay added.
    pub provides: &'static [&'static str],
    /// What the **build** must be told for the component to work — see [`Requirements`].
    ///
    /// Stated on the row rather than looked up by name elsewhere, because it is a fact about this
    /// component and about nothing else. Every row that requires nothing borrows
    /// [`EMPTY_REQUIREMENTS`], so the table says so rather than leaving the field to be filled in by
    /// whoever reads it.
    pub requirements: &'static Requirements,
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
        requirements: &EMPTY_REQUIREMENTS,
        fact: Some("axp2101.md"),
        invariants: &["it owns its bus handle and takes no board facts — pins, ports and the address are the application's", "it reaches the bus through bus_write / bus_read / bus_write_read and nothing else", "it reports failure by returning false, never by logging", "it reads only: the power tree — what gets written — is the board's"],
    },
    Row {
        name: "bm8563",
        kind: ComponentKind::Driver,
        description: "A BM8563 real-time clock: a battery-backed wall clock, over I2C.",
        bus: Some("i2c"),
        provides: &["timekeeping.rtc"],
        requirements: &EMPTY_REQUIREMENTS,
        fact: Some("bm8563.md"),
        invariants: &["it owns its bus handle and takes no board facts — pins, ports and the address are the application's", "it reaches the bus through bus_write / bus_read / bus_write_read and nothing else", "it reports failure by returning false, never by logging", "a time that cannot be trusted is not a time: the voltage-low flag makes now() return false", "the clock is read and written as one seven-register frame, not register by register"],
    },
    Row {
        name: "bmi270",
        kind: ComponentKind::Driver,
        description: "A BMI270 inertial measurement unit: three axes of acceleration, three of rotation and its own temperature, over I2C.",
        bus: Some("i2c"),
        provides: &["sensing.imu"],
        requirements: &EMPTY_REQUIREMENTS,
        fact: Some("bmi270.md"),
        invariants: &["it owns its bus handle and takes no board facts — pins, ports and the address are the application's", "it reaches the bus through bus_write / bus_read / bus_write_read and nothing else", "it reports failure by returning false, never by logging", "it reads the range registers rather than assuming the reset default; an unknown range is a failure", "the counts are signed, two's-complement words"],
    },
    Row {
        name: "ft6336",
        kind: ComponentKind::Driver,
        description: "A FocalTech FT6336 capacitive touch controller: one touch point, read register by register over I2C.",
        bus: Some("i2c"),
        provides: &["media.touch"],
        requirements: &EMPTY_REQUIREMENTS,
        fact: Some("ft6336.md"),
        invariants: &["it owns its bus handle and takes no board facts — pins, ports and the address are the application's", "it reaches the bus through bus_write / bus_read / bus_write_read and nothing else", "it reports failure by returning false, never by logging", "status 0 is a successful read with no finger, not a failure", "a coordinate is twelve bits, high nibble first"],
    },
    Row {
        name: "ili9342",
        kind: ComponentKind::Driver,
        description: "An ILI9342 panel controller: the CoreS3's 320x240 IPS, driven over SPI command by command.",
        bus: Some("spi"),
        provides: &["media.display"],
        requirements: &EMPTY_REQUIREMENTS,
        fact: Some("ili9342.md"),
        invariants: &["it owns its bus handle and takes no board facts — the reset line, the data/command line, the backlight and the clock are the board's", "it reaches the panel through bus_command / bus_data / bus_delay_ms and nothing else", "it reports failure by returning false, never by logging", "the panel's facts — geometry, revision, colour order, the frame it is left in — live in the header"],
    },
    Row {
        name: "sen66",
        kind: ComponentKind::Driver,
        description: "A Sensirion SEN66 environmental sensor: PM1.0, PM2.5, PM4.0 and PM10, temperature, humidity, VOC and NOx indexes, and CO2, read by command over I2C.",
        bus: Some("i2c"),
        provides: &["sensing.particulate", "sensing.temperature", "sensing.humidity", "sensing.co2", "sensing.voc", "sensing.nox"],
        requirements: &EMPTY_REQUIREMENTS,
        fact: Some("sen66.md"),
        invariants: &["it owns its bus handle and takes no board facts — pins, ports and the address are the application's", "it reaches the bus through bus_write / bus_read / bus_write_read and nothing else", "it reports failure by returning false, never by logging", "a sample is produced on the part's clock, not the caller's", "a reply whose CRC-8 disagrees is a failed reading, not a value", "one read returns all nine values — the device sends them together, and half a sample is not a sample"],
    },
    Row {
        name: "sht20",
        kind: ComponentKind::Driver,
        description: "A Sensirion SHT20 humidity-and-temperature sensor, read by command over I2C.",
        bus: Some("i2c"),
        provides: &["sensing.temperature", "sensing.humidity"],
        requirements: &EMPTY_REQUIREMENTS,
        fact: Some("sht20.md"),
        invariants: &["it owns its bus handle and takes no board facts — pins, ports and the address are the application's", "it reaches the bus through bus_write / bus_read / bus_write_read and nothing else", "it reports failure by returning false, never by logging", "a reply whose CRC-8 disagrees is a failed reading, not a value", "a measurement is the sensor's hold-master mode — one bus_write_read (0xE3 / 0xE5) per reading, and nothing in this driver waits"],
    },
    Row {
        name: "sps30",
        kind: ComponentKind::Driver,
        description: "A Sensirion SPS30 particulate-matter sensor: PM1.0, PM2.5, PM4.0 and PM10, read by command over I2C.",
        bus: Some("i2c"),
        provides: &["sensing.particulate"],
        requirements: &EMPTY_REQUIREMENTS,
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
        requirements: &EMPTY_REQUIREMENTS,
        fact: Some("st7789.md"),
        invariants: &["it owns its bus handle and takes no board facts — the reset line, the data/command line, the backlight and the clock are the board's", "it reaches the panel through bus_command / bus_data / bus_delay_ms and nothing else", "it reports failure by returning false, never by logging", "the panel's facts — geometry and colour order — live in the header"],
    },
    Row {
        name: "veml7700",
        kind: ComponentKind::Driver,
        description: "A Vishay VEML7700 ambient-light sensor: the raw 16-bit ALS count, unscaled, over I2C.",
        bus: Some("i2c"),
        provides: &["sensing.light"],
        requirements: &EMPTY_REQUIREMENTS,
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
        requirements: &EMPTY_REQUIREMENTS,
        fact: None,
        invariants: &[],
    },
    Row {
        name: "ble",
        kind: ComponentKind::Library,
        description: "A BLE GATT peripheral: it maps characteristic UUIDs to stack handles, routes a peer's write to the characteristic that owns it, and publishes values as notifications.",
        bus: None,
        provides: &["radio.bluetooth"],
        requirements: &BLE_REQUIREMENTS,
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
        requirements: &EMPTY_REQUIREMENTS,
        fact: None,
        invariants: &[],
    },
    Row {
        name: "ramen",
        kind: ComponentKind::Library,
        description: "RAMEN: a compact single-header C++20 message-passing framework for hard real-time embedded systems.",
        bus: None,
        provides: &[],
        requirements: &EMPTY_REQUIREMENTS,
        fact: None,
        invariants: &[],
    },
    Row {
        name: "rolling_average",
        kind: ComponentKind::Library,
        description: "A sliding-window average of float samples, over storage the caller owns.",
        bus: None,
        provides: &[],
        requirements: &EMPTY_REQUIREMENTS,
        fact: None,
        invariants: &[],
    },
    Row {
        name: "toolkit",
        kind: ComponentKind::Library,
        description: "One loop on a FreeRTOS task of its own, and the one logging seam: the seam both application frameworks stand on.",
        bus: None,
        provides: &[],
        requirements: &EMPTY_REQUIREMENTS,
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
        requirements: &EMPTY_REQUIREMENTS,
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
        requirements: &EMPTY_REQUIREMENTS,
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
        requirements: &EMPTY_REQUIREMENTS,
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
        requirements: &EMPTY_REQUIREMENTS,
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
        requirements: &EMPTY_REQUIREMENTS,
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

/// The **host seam** a component that reaches hardware through an injected interface must be handed —
/// the names written down once so the firmware's header, `main/`'s spawn and the unit's own host test
/// read them from the same place rather than each guessing a spelling.
///
/// `ble::Host` is the abstract seam; `ble::test::FakeHost` is the double `ble`'s `test/` directory
/// ships, and the **same** `<ble_host.hpp>` include resolves to each — the component's `test/` comes
/// first on a host test's include path, so one line compiles on both targets.
#[derive(Clone, Copy)]
pub struct HostSeam {
    /// The include that declares the seam.
    pub include: &'static str,
    /// The abstract type the real stack and the fake both implement.
    pub type_name: &'static str,
    /// The constructor argument's name, which `main/` and the test both pass.
    pub param: &'static str,
    /// The member the argument is kept as, in the house `<word>_` style.
    pub member: &'static str,
    /// The concrete fake the unit's host test builds.
    pub fake_type: &'static str,
    /// The include that declares the real host — `main/`'s, on a chip.
    pub real_include: &'static str,
    /// The real implementation `main/` owns and hands over at `spawn`.
    pub real_type: &'static str,
}

/// What a component **requires of the build** — the facts about the platform it is compiled for that
/// none of its own files can state.
///
/// A component states what it *is* (`description`, `provides`, `invariants`); this states what it
/// needs written *elsewhere*: the `sdkconfig` lines its capability is not free without, the host seam
/// a unit that holds it must be handed, and the include roots its own host test compiles against.
///
/// It is stated once, on the row of the component it belongs to ([`Row::requirements`]), and
/// [`spec_from_row`] projects it into the spec — so the rendered `SPIRE.component.yaml` beside the
/// component *records* it too, and the plan's `ble` copy is the only one that changes (the other
/// twenty state nothing, and an unstated requirement is not serialised). The scaffold still reads the
/// table rather than that file, which is the one thing B2 does not buy.
#[derive(Clone, Copy)]
pub struct Requirements {
    /// The `sdkconfig` lines the component is not free without — `CONFIG_BT_ENABLED=y` and the rest
    /// that make `ble::NimbleHost` exist at all.
    pub kconfig: &'static [&'static str],
    /// The seam a unit that holds the component is handed, when it cannot construct it alone.
    pub seam: Option<&'static HostSeam>,
    /// The include roots the component's host test needs on its path.
    pub host_test_requires: &'static [&'static str],
}

/// What a component the table says nothing about requires: nothing. Shared, so a row (or a lookup
/// miss) borrows a value rather than allocating one.
pub const EMPTY_REQUIREMENTS: Requirements = Requirements {
    kconfig: &[],
    seam: None,
    host_test_requires: &[],
};

/// The seam `ble` is handed. It owns no radio — its own manifest says it reaches the stack through
/// `Host` and nothing else — so a unit that holds it takes a `ble::Host&`, and the scaffold writes
/// that seam in the header, in `main/` and in the unit's own host test.
pub const BLE_HOST_SEAM: HostSeam = HostSeam {
    include: "ble_host.hpp",
    type_name: "ble::Host",
    param: "host",
    member: "host_",
    fake_type: "ble::test::FakeHost",
    real_include: "ble_nimble.hpp",
    real_type: "ble::NimbleHost",
};

/// `ble`'s requirements: the nimBLE stack switched on, the host it is reached through, and the
/// FlatBuffers include its own host test compiles against.
const BLE_REQUIREMENTS: Requirements = Requirements {
    kconfig: &["CONFIG_BT_ENABLED=y", "CONFIG_BT_NIMBLE_ENABLED=y"],
    seam: Some(&BLE_HOST_SEAM),
    host_test_requires: &["flatbuffers/include"],
};

impl HostSeam {
    /// The seam as a **spec** holds it — the const table's `&'static str` names copied into the owned
    /// form a rendered `SPIRE.component.yaml` is read back into.
    ///
    /// The one direction that exists. `ComponentSeam` cannot lend its names back to this table, so a
    /// spec can never become the catalogue's authority; what it can do is state, beside the component,
    /// the same seven names a row states in code.
    pub fn to_spec(&self) -> ComponentSeam {
        ComponentSeam {
            include: self.include.to_string(),
            type_name: self.type_name.to_string(),
            param: self.param.to_string(),
            member: self.member.to_string(),
            fake_type: self.fake_type.to_string(),
            real_include: self.real_include.to_string(),
            real_type: self.real_type.to_string(),
        }
    }
}

/// The row for `name`, when this build has one.
///
/// `None` is not a failure: a component the table does not describe is one the tree alone is enough
/// for, and its spec is implied from its own manifest.
pub fn row_for(name: &str) -> Option<&'static Row> {
    let ident = ident_of(name);
    ROWS.iter().find(|row| row.name == ident)
}

/// What the component `id` requires of the build — see [`Requirements`].
///
/// The row's own field, found the way a spec is ([`row_for`]): the table states the requirement on the
/// component, so there is no second list for `requirements_for` to fall out of step with — the `match`
/// on the identifier used to be exactly that, and it had to name a component the table might not.
///
/// A row this table does not describe requires nothing, and borrows the shared empty value.
pub fn requirements_for(id: &str) -> &'static Requirements {
    row_for(id)
        .map(|row| row.requirements)
        .unwrap_or(&EMPTY_REQUIREMENTS)
}

/// Put the catalogue's three **requirements** on `spec`, wherever `spec` came from.
///
/// These are the fields a build applies, and the row is the only thing that states them for the build:
/// the scaffold's `sdkconfig` lines, the seam a unit that holds the component is handed, and the
/// include roots the unit's own host test needs all read [`requirements_for`]. A spec that states them
/// differently is therefore not a second opinion — it describes a build nobody gets — which is why
/// [`crate::subsystems::project::component_provenance`] reports the difference and its repair applies
/// this function rather than asking anybody which record they meant.
///
/// Nothing else moves. The prose, the invariants, the roles, the device and the facts are the
/// project's to author, and a row states none of them *as a requirement*.
///
/// A component this table does not describe is left exactly as it is: no row means no second opinion,
/// and that component's requirements are the project's own.
pub fn state_requirements_on(spec: &mut ComponentSpec) {
    let Some(row) = row_for(&spec.name) else {
        return;
    };
    spec.kconfig = row
        .requirements
        .kconfig
        .iter()
        .map(|line| line.to_string())
        .collect();
    spec.seam = row.requirements.seam.map(HostSeam::to_spec);
    spec.host_test_requires = row
        .requirements
        .host_test_requires
        .iter()
        .map(|root| root.to_string())
        .collect();
}

/// What a component requires of the build, **as this project states it** — the row's three facts where
/// the catalogue describes the component, the record's where it does not ([`stated_requirements`]).
///
/// Owned rather than static, because half of it is: a row's lines are `&'static str` and a record's are
/// the strings it was rendered from, and the phase that writes the build files needs both in one form.
/// The three fields are [`Requirements`]' own, in the order its doc names them.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct StatedRequirements {
    /// The `sdkconfig` lines the component is not free without.
    pub kconfig: Vec<String>,
    /// The seam a unit that holds the component is handed, when it cannot construct it alone.
    pub seam: Option<ComponentSeam>,
    /// The include roots the component's host test needs on its path.
    pub host_test_requires: Vec<String>,
}

impl StatedRequirements {
    /// A row's three facts, copied into the owned form a build file is written from.
    fn of_row(requirements: &Requirements) -> Self {
        Self {
            kconfig: requirements
                .kconfig
                .iter()
                .map(|line| line.to_string())
                .collect(),
            seam: requirements.seam.map(HostSeam::to_spec),
            host_test_requires: requirements
                .host_test_requires
                .iter()
                .map(|root| root.to_string())
                .collect(),
        }
    }

    /// A record's three facts — the same fields, read from the spec a person wrote rather than from a
    /// row.
    fn of_record(spec: &ComponentSpec) -> Self {
        Self {
            kconfig: spec.kconfig.clone(),
            seam: spec.seam.clone(),
            host_test_requires: spec.host_test_requires.clone(),
        }
    }
}

/// **What the component `component` requires of this build** — the rule the scaffold applies.
///
/// The **row** where the table describes the component, the **record** `specs` holds where it does not.
/// Not "the record always": a record of a component the catalogue describes may predate the row —
/// [`state_requirements_on`] and its repair are what fix that — and letting the record win would drop a
/// shipped component's `CONFIG_BT_*` from every build made from a library whose record was stale. Not
/// "the row always" either: a component the table never heard of states its requirement in its own
/// record, and a scaffold that read only the table would silently build it without one.
///
/// `specs` is the library's records, resolved by the caller that holds the graph's handle: the scaffold
/// reads no store itself, so the plan phase still runs before a tree exists. A component neither
/// describes requires nothing — the answer [`requirements_for`] gives it too.
pub fn stated_requirements(component: &str, specs: &[ComponentSpec]) -> StatedRequirements {
    if let Some(row) = row_for(component) {
        return StatedRequirements::of_row(row.requirements);
    }
    let ident = ident_of(component);
    specs
        .iter()
        .find(|spec| ident_of(&spec.name) == ident)
        .map(StatedRequirements::of_record)
        .unwrap_or_default()
}

/// Turn a row into the spec the graph stores. A driver's `part` is its own name: every driver here
/// is looked up in `device-facts` by exactly the word its directory uses.
///
/// The requirements come across too, so a spec built from a row states what the row states — the same
/// three facts the rendered copy carries, projected from the one place they are written down.
pub fn spec_from_row(row: &Row) -> ComponentSpec {
    let mut spec = ComponentSpec::new(row.name, row.kind);
    spec.description = row.description.to_string();
    spec.device = row.bus.map(|bus| ComponentDevice {
        part: row.name.to_string(),
        bus: bus.to_string(),
        address: None,
    });
    spec.provides = row.provides.iter().map(|path| path.to_string()).collect();
    spec.kconfig = row
        .requirements
        .kconfig
        .iter()
        .map(|line| line.to_string())
        .collect();
    spec.seam = row.requirements.seam.map(HostSeam::to_spec);
    spec.host_test_requires = row
        .requirements
        .host_test_requires
        .iter()
        .map(|root| root.to_string())
        .collect();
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
    use crate::subsystems::project::component_persist::{check_kind, COMPONENT_SPEC_FILE};
    use crate::subsystems::project::component_provenance::provenance_problems;
    use crate::subsystems::project::component_spec::{parse_yaml, render_yaml};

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

    /// The prose is the whole point of the table, so the structure it is written in is checked rather
    /// than trusted: a description that runs on for a paragraph, or a driver that names no bus, is a
    /// spec that reads as if it were the tree's own when it is one person's recollection.
    #[test]
    fn every_row_states_the_structure_its_kind_allows() {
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

    /// `ble`'s requirements are the three things a build file has to say for it — the nimBLE stack
    /// switched on, the host seam it is constructed with, and the include its own host test compiles
    /// against. Stated here so the scaffold's three readers are checked against one entry rather than
    /// against each other.
    #[test]
    fn ble_states_the_stack_the_host_and_the_include_its_host_test_needs() {
        let requirements = requirements_for("ble");
        assert_eq!(
            requirements.kconfig,
            &["CONFIG_BT_ENABLED=y", "CONFIG_BT_NIMBLE_ENABLED=y"],
            "the stack, and the nimBLE host `ble_nimble.hpp` declares only beneath it"
        );
        let seam = requirements
            .seam
            .expect("`ble` owns no radio, so a unit holding it takes a host");
        assert_eq!(seam.include, "ble_host.hpp");
        assert_eq!(seam.type_name, "ble::Host");
        assert_eq!(seam.param, "host");
        assert_eq!(seam.member, "host_");
        assert_eq!(seam.real_include, "ble_nimble.hpp");
        assert_eq!(seam.real_type, "ble::NimbleHost");
        assert_eq!(seam.fake_type, "ble::test::FakeHost");
        assert_eq!(
            requirements.host_test_requires,
            &["flatbuffers/include"],
            "`ble_flatbuffers.hpp` includes a vendored header the chip build gets transitively"
        );
    }
    /// **A requirement's truth, as far as a read can state it.** Two of the three fields name *files*,
    /// and a file that moved is a fact the tree answers before any build does.
    ///
    /// Phase 17 closed with "its *authority* is settled; its *truth* is a compile's to check", and that
    /// is still right about `kconfig`: no read here can say whether `CONFIG_BT_NIMBLE_ENABLED=y`
    /// switches a stack on. But `seam` and `host_test_requires` are **paths in this tree**, and the
    /// scaffold writes them into a header, a `main/` and a unit's test — so a renamed header or a moved
    /// include root reaches a reader as a build error about a missing file, three layers away from the
    /// catalogue row that is wrong. This is that check, at the row:
    ///
    /// - `seam.include` resolves in the component's `include/` (the abstract type) **and** in its
    ///   `test/` (the fake) — the same spelling on both, which is what the seam relies on;
    /// - `seam.real_include` resolves in `include/`, and the three headers declare the classes the seam
    ///   names, so a rename is a finding here rather than a name nobody's `#include` resolves;
    /// - each `host_test_requires` root is a directory **under `components/`**, which is how the
    ///   scaffold puts it on a host test's include path;
    /// - a `CONFIG_*` line has the structure `sdkconfig` reads: the prefix, one `=`, no space.
    ///
    /// A row for another project names another tree's files, so the rows this tree answers for are the
    /// ones [`row_is_here`] names — the same gate the provenance check above uses, rather than a second
    /// opinion about which rows are this tree's.
    #[test]
    fn every_requirement_the_catalogue_states_is_a_path_this_tree_has() {
        let root = idf_root();
        let components = root.join("components");
        let mut stated = 0usize;
        for row in rows() {
            if !row_is_here(&root, row) {
                continue;
            }
            for line in row.requirements.kconfig {
                stated += 1;
                assert!(
                    line.starts_with("CONFIG_")
                        && line.matches('=').count() == 1
                        && !line.contains(' '),
                    "{}: `{line}` is not a line `sdkconfig` reads — `CONFIG_NAME=value`, no space",
                    row.name
                );
            }
            if let Some(seam) = row.requirements.seam {
                stated += 1;
                let component = components.join(row.name);
                let include = component.join("include");
                for header in [seam.include, seam.real_include] {
                    assert!(
                        include.join(header).is_file(),
                        "{}: the seam names `include/{header}`, and this tree does not have it",
                        row.name
                    );
                }
                assert!(
                    component.join("test").join(seam.include).is_file(),
                    "{}: the seam's own include is on a host test's path through `test/` as well, \
                     and `test/{}` is not there to answer it",
                    row.name,
                    seam.include
                );
                // The three classes the seam names, in the three headers that declare them: the
                // abstract type in `include/`, the real one beneath it in the same directory, and the
                // fake in `test/`. A rename is a finding here rather than a name nobody's `#include`
                // resolves.
                for (header, type_name, at) in [
                    (seam.include, seam.type_name, "include"),
                    (seam.real_include, seam.real_type, "include"),
                    (seam.include, seam.fake_type, "test"),
                ] {
                    let leaf = type_name.rsplit("::").next().unwrap_or_default();
                    let path = component.join(at).join(header);
                    let text = std::fs::read_to_string(&path).unwrap_or_default();
                    assert!(
                        text.contains(&format!("class {leaf}"))
                            || text.contains(&format!("struct {leaf}")),
                        "{}: the seam names `{type_name}`, and `{at}/{header}` does not declare `{leaf}`",
                        row.name
                    );
                }
            }
            for required in row.requirements.host_test_requires {
                stated += 1;
                assert!(
                    components.join(required).is_dir(),
                    "{}: the host test needs `{required}` on its path, and `components/{required}` \
                     is not a directory this tree has",
                    row.name
                );
            }
        }
        assert!(
            stated > 0,
            "not one requirement in {} names a path — this table is not describing this tree",
            root.display()
        );
    }

    /// The seam crosses into a spec **unchanged** — the same seven names in the same places. One string
    /// rather than seven assertions, because the failure this guards is a transposition: a `fake_type`
    /// copied from `real_type` would compile, read plausibly, and build the wrong class in a host test.
    #[test]
    fn a_seams_names_cross_into_a_spec_unchanged() {
        assert_eq!(
            BLE_HOST_SEAM.to_spec().to_string(),
            "include ble_host.hpp, type ble::Host, param host, member host_, fake \
             ble::test::FakeHost, real ble_nimble.hpp of ble::NimbleHost"
        );
    }

    /// **A spec built from a row states what the row states** — the projection cannot hold a second
    /// opinion about a requirement, because there is nothing else for it to read.
    ///
    /// Both halves matter: `ble`'s spec carries the three facts its row does, and a row that requires
    /// nothing produces a spec that says nothing — so a `skip_serializing_if` copy of any other
    /// component still renders exactly as it did before requirements existed.
    #[test]
    fn a_row_spec_carries_what_its_row_requires() {
        let ble = spec_from_row(row_for("ble").expect("the table knows this component"));
        let requirements = requirements_for("ble");
        assert_eq!(
            ble.kconfig, requirements.kconfig,
            "the `sdkconfig` lines the scaffold writes are the row's, line for line"
        );
        assert_eq!(
            ble.seam,
            requirements.seam.map(HostSeam::to_spec),
            "the seam the host test builds against is the row's, all seven names"
        );
        assert_eq!(
            ble.host_test_requires, requirements.host_test_requires,
            "the include root its own host test needs is the row's"
        );

        let sht20 = spec_from_row(row_for("sht20").expect("the table knows this part"));
        assert!(
            sht20.kconfig.is_empty() && sht20.seam.is_none() && sht20.host_test_requires.is_empty(),
            "a component that requires nothing of the build says nothing"
        );
    }

    /// **The rendered copy beside `ble` is the projection of its row** — the acceptance B2 is judged
    /// by. The graph is authority and the file is its projection, so the two are compared field by
    /// field and the text byte for byte: a copy that states a requirement its row does not (or the
    /// other way round) would make the audit report drift on a record nobody touched.
    #[test]
    fn the_copy_beside_ble_states_what_its_row_states() {
        let path = idf_root()
            .join("components")
            .join("ble")
            .join(COMPONENT_SPEC_FILE);
        let text =
            std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let copy = parse_yaml(&text).expect("the copy is a component spec");
        let row = row_for("ble").expect("the table knows this component");
        assert_eq!(
            copy,
            spec_from_row(row),
            "components/ble/{COMPONENT_SPEC_FILE} states what its row states"
        );
        assert_eq!(
            render_yaml(&copy),
            text,
            "and is exactly what the graph would render from the row"
        );
    }

    /// A requirement is found by the identifier the component has, not by a prefix of a unit's name:
    /// `Ble` is `ble`, and `ble_publisher` — a unit, not a component — states nothing. A component that
    /// states no requirement borrows the shared empty value rather than allocating one.
    #[test]
    fn a_requirement_is_found_by_the_component_identifier_and_by_nothing_else() {
        assert!(
            std::ptr::eq(requirements_for("Ble"), requirements_for("ble")),
            "an id is normalised the way a row's name is"
        );

        let publisher = requirements_for("ble_publisher");
        assert!(publisher.kconfig.is_empty());
        assert!(publisher.seam.is_none());
        assert!(publisher.host_test_requires.is_empty());

        let no_requirements = requirements_for("sen66");
        assert!(no_requirements.kconfig.is_empty());
        assert!(no_requirements.seam.is_none());
        assert!(no_requirements.host_test_requires.is_empty());
    }

    /// **The two doors that put the catalogue's requirements on a spec state one thing.** `spec_from_row`
    /// mints a spec from the row it was handed; `state_requirements_on` writes them onto a spec somebody
    /// else wrote, finding the row by the spec's own name. They have to agree for every row, or a repair
    /// would correct a record into a structure the projection beside it would never produce.
    ///
    /// This is also the check that every row's `name` round-trips through the lookup: a row the table
    /// holds but `row_for` cannot find by name would state nothing here.
    #[test]
    fn every_row_states_its_requirements_on_a_bare_spec() {
        for row in ROWS {
            let mut bare = ComponentSpec::new(row.name, row.kind);
            state_requirements_on(&mut bare);
            let projected = spec_from_row(row);
            assert_eq!(bare.kconfig, projected.kconfig, "`{}`'s kconfig", row.name);
            assert_eq!(bare.seam, projected.seam, "`{}`'s seam", row.name);
            assert_eq!(
                bare.host_test_requires, projected.host_test_requires,
                "`{}`'s host-test include roots",
                row.name
            );
        }
    }

    /// A component the table does not describe is left exactly as its author wrote it: no row means no
    /// second opinion, and the catalogue must not read its own silence as an answer.
    #[test]
    fn a_component_the_table_does_not_describe_keeps_the_requirements_it_has() {
        let mut mine = ComponentSpec::new("probe", ComponentKind::Library);
        mine.kconfig = vec!["CONFIG_PROBE_ENABLED=y".to_string()];
        mine.seam = Some(BLE_HOST_SEAM.to_spec());
        mine.host_test_requires = vec!["probe/include".to_string()];

        let mut stated = mine.clone();
        state_requirements_on(&mut stated);
        assert_eq!(stated.kconfig, mine.kconfig);
        assert_eq!(stated.seam, mine.seam);
        assert_eq!(stated.host_test_requires, mine.host_test_requires);
    }

    /// **The scaffold's resolver: the row where the table describes the component, the record where it
    /// does not** — the one rule the three build files are written from.
    ///
    /// Both halves are asserted on the same call, because the failure this guards is the wrong half
    /// winning: a record of a component the table describes must not be able to state a `kconfig` line
    /// the build then honours (that is how a stale `ble` record drops the Bluetooth stack from a build
    /// that compiled before), and a record of a component the table never heard of must be what the
    /// build is written from (a scaffold reading only the table would build it without its settings
    /// and report nothing).
    #[test]
    fn the_catalogue_answers_where_it_describes_the_component_and_the_record_where_it_does_not() {
        let mut probe = ComponentSpec::new("probe", ComponentKind::Library);
        probe.kconfig = vec!["CONFIG_PROBE_ENABLED=y".to_string()];
        probe.seam = Some(BLE_HOST_SEAM.to_spec());
        probe.host_test_requires = vec!["probe/include".to_string()];

        let stated = stated_requirements("probe", std::slice::from_ref(&probe));
        assert_eq!(
            stated.kconfig, probe.kconfig,
            "a component the table does not describe states its own `sdkconfig` lines"
        );
        assert_eq!(stated.seam, probe.seam, "and its own seam, all seven names");
        assert_eq!(
            stated.host_test_requires, probe.host_test_requires,
            "and the include roots its own host test needs"
        );

        // A stale record of a component the catalogue **does** describe: every field contradicts the
        // row, and the row wins on all three.
        let mut stale = ComponentSpec::new("ble", ComponentKind::Library);
        stale.kconfig = vec!["CONFIG_BT_ENABLED=n".to_string()];
        stale.host_test_requires = vec!["elsewhere/include".to_string()];
        let stated = stated_requirements("Ble", &[stale]);
        let row = requirements_for("ble");
        assert_eq!(
            stated.kconfig,
            row.kconfig.to_vec(),
            "the row is authority where the catalogue speaks, under any spelling of the id"
        );
        assert_eq!(stated.seam, row.seam.map(HostSeam::to_spec));
        assert_eq!(stated.host_test_requires, row.host_test_requires.to_vec());

        // Neither speaker: the shared empty answer, not an error. `ble_publisher` is a *unit* of an
        // application and not a component, so both authorities are silent about it.
        let stated = stated_requirements("ble_publisher", &[]);
        assert!(stated.kconfig.is_empty() && stated.seam.is_none());
        assert!(stated.host_test_requires.is_empty());
    }
}
