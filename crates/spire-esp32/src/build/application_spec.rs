// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! The **application spec** — what an application *is*, decided before any of it is written.
//!
//! An application is not assembled out of parts whose shape somebody already knows. It is a
//! **composition**: a few units of work — drivers and pure algorithms, which are framework-agnostic —
//! arranged into loops, messages and wiring, which is the application's own. Deciding that
//! arrangement is the **composition**, and this module is its artifact: a typed spec a person writes
//! and a tool can *check*, because an arrangement nobody checks is an arrangement nobody can review.
//! Its sibling here is the **design brief** ([`DesignBrief`]) — a description read into capabilities
//! and units, one step earlier and deliberately smaller.
//!
//! # Why a spec and not a paragraph
//!
//! A paragraph cannot be reviewed — "read the SPS30 on a timer and show the average" is silent about
//! who owns the timer, what the average is computed over, and which pins the sensor is on. A spec
//! names every one of those, and each answer is either right or wrong:
//!
//! * **units** — a `component` (a driver on a bus, or a pure library), an `actor` (a `Message` and the
//!   state behind it), or a ramen `stage` (a pair of ports);
//! * **wiring** — which unit talks to which, stated rather than implied;
//! * **resources** — the devices the application declares it composes against, each with the
//!   capability — or capabilities — it *is*, how it is reached (a part of the board, or a driver
//!   this project has, writes, or depends on), and the pins, buses and addresses it sits on, which
//!   belong to the **application** and never to a component (the rule the whole component library
//!   rests on);
//! * the **board** itself, and the **framework** the above is written for.
//!
//! That is the review: a person reads that `sps30` is a driver, `air_quality` wraps `rolling_average`,
//! and `view` renders — and can say "yes" or "no" in ten seconds, without reading a line of generated
//! code.
//!
//! # The framework comes first, and it is derived rather than guessed
//!
//! The framework shapes everything downstream — the `main/` template, the decomposition idiom, the
//! prompts — so it is decided before the decomposition. It is best **derived from the description and
//! confirmed**, not picked blind, because the shape of the decomposition *is* the framework:
//!
//! * **human timescale, interactive, command/event-driven → [`ApplicationFramework::Actors`]** — a
//!   touch screen, a menu, a reading that updates once a second, a device that reacts to commands and
//!   timers while holding state;
//! * **machine timescale, high-rate data flowing through stages → [`ApplicationFramework::Ramen`]** —
//!   video frames, kHz samples, an inference pipeline, where a value is *moved and transformed*
//!   rather than *waited on*.
//!
//! A *stream* is a component's job either way — a Klipper status channel and a sensor bus are both
//! drivers — so what decides the framework is whether the application **reacts** to the data or
//! **pumps** it through stages. The framework is stated in the composition a person writes, and the
//! rule is kept here because [`validate`] is what holds a composition to it.
//!
//! # What validation can and cannot promise
//!
//! [`validate`] checks nine things, each one a failure that would otherwise reach the compiler or a
//! board: no mixed frameworks, a message for every actor, every edge resolving, components that are
//! framework-agnostic, every driver declared as a **resource** of its own name (where its bus and
//! address live), nothing invented-and-unused, a **declared resource** behind every device a unit
//! reaches, **exactly one owner** for each such resource — a device is held in one actor's state,
//! and every other actor messages that owner — and, when the transport is `ble`, the **wire
//! contract** a phone discovers: one GATT service and the characteristics under it, each naming the
//! messages it carries.
//!
//! What it deliberately does **not** promise is the type-level half — that a message is trivially
//! copyable and default-constructible. A spec names a message; whether that name is a type the
//! mailbox can hold is not a spec's business, and the gate for it is the compile: `spire::Actor`'s
//! `static_assert`s and the `actors` component's host test, which runs on this machine.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::build::board_compat::BoardFacts;
use crate::build::idf_projects::message_type_name;

/// The `CMakeLists.txt` marker that records an application's framework.
///
/// Stated rather than inferred, for the same reason a component states its kind: a later reader — a
/// prompt, a person, another tool — has to be able to tell what an application is without deducing it
/// from the shape of `main/`.
pub const APPLICATION_FRAMEWORK_KEY: &str = "SPIRE_APPLICATION_FRAMEWORK";

/// The application framework a spec is written for.
///
/// Adding one is adding a variant *and* the three things it implies: a `main/` template, a
/// decomposition idiom, and a host test that can be run on this machine. That is why this is an enum
/// rather than a free string — a framework the tool does not know is a refusal, not a guess.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ApplicationFramework {
    /// Synchronous, inline dataflow: a value is pushed through wired stages on the producer's own
    /// stack. Machine timescale.
    Ramen,
    /// A mailbox, a task and `on_message`: units react to messages while holding their own state.
    /// Human timescale.
    Actors,
}

impl ApplicationFramework {
    pub fn as_str(self) -> &'static str {
        match self {
            ApplicationFramework::Ramen => "ramen",
            ApplicationFramework::Actors => "actors",
        }
    }

    /// The kind a unit has under this framework — the one thing the model does not get to choose.
    pub fn unit_kind(self) -> UnitKind {
        match self {
            ApplicationFramework::Ramen => UnitKind::Stage,
            ApplicationFramework::Actors => UnitKind::Actor,
        }
    }

    /// The line an application states its framework with, as the scaffold writes it.
    pub fn marker_line(self) -> String {
        format!("set({APPLICATION_FRAMEWORK_KEY} {})", self.as_str())
    }
}

/// What a unit of work is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UnitKind {
    /// **Framework-agnostic**: a driver on a bus, or pure code. Knows no pins, no task, no mailbox and
    /// no framework — which is what makes it reusable in an application that chose the other one.
    Component,
    /// A classical actor: a `Message` type, the state behind it, and the refs it sends to.
    Actor,
    /// A ramen dataflow stage: what it pulls and what it pushes.
    Stage,
}

/// What a component *is*, when it is one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ComponentRole {
    /// One device on one bus: a protocol, reached through a bus handle. It needs a seam so a host test
    /// can stand in for the device.
    Driver,
    /// Pure code: an algorithm, a filter, a codec. It has no bus and needs no fake.
    Library,
}

/// Where a component's code comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UnitSource {
    /// Already in the library the application is built against — the composition names it.
    Existing,
    /// Not written yet: a stub to generate and fill, from a datasheet or a description.
    Stub,
    /// **Published on the ESP Component Registry** — not written by this project at all. The
    /// application *depends on* it by its registry name, and the scaffold writes that into the
    /// application's manifest (`main/idf_component.yml`) rather than stubbing it into the library.
    Published,
}

/// One unit of work.
///
/// One struct rather than three, because a spec is read by a person: the fields a kind does not use
/// are `None` or empty, and [`validate`] refuses any field a kind may not carry — so a component
/// cannot quietly grow a `message`, which would make it framework-dependent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unit {
    /// The name the spec, the wiring and `uses` refer to it by. Becomes the component
    /// directory or the class name, so it is lower_snake.
    pub id: String,
    pub kind: UnitKind,
    /// The unit in **English**: what this actor (or stage, or driver) does, in the person's own words.
    ///
    /// The per-unit half of [`ApplicationSpec::description`]: the slice of the design that belongs to
    /// this one unit, carried verbatim into the unit's generated header as its doc comment. Optional
    /// because a driver's `provides` line is usually all it needs; an actor almost always has one, since
    /// "what does this actor do on receiving X" is a question the fields — a message type and a state
    /// hint — cannot answer. Prose only: no guard, no arithmetic, no rendering, no page transition.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Components only: driver or library.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<ComponentRole>,
    /// Components only: existing, a stub to write, or published upstream.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<UnitSource>,
    /// `published` components only: the fully-qualified registry name (`espressif/esp_lcd_st7701`),
    /// as components.espressif.com names it.
    ///
    /// It is a **managed dependency** of the application, not a component of the library — so it is
    /// resolved at build time by the application's manifest and is never stubbed. The `id` stays the
    /// local name the composition and the wiring speak.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registry: Option<String>,
    /// **Components only: the class its own header declares**, namespace-qualified and written exactly as
    /// a caller writes it (`rolling_average::RollingAverage`).
    ///
    /// The tool names the components it scaffolds (`rolling_average` → `RollingAverage`), and a library's
    /// own component need not follow that — `ble` declares `Peripheral`, and `type_name("ble")` would say
    /// `Ble`. A unit that wraps a component **holds a member of that class**, and a member the header does
    /// not declare is state the fill cannot write: the source defines bodies and declares nothing. So the
    /// design states the type rather than the scaffold predicting it from the id.
    ///
    /// Optional because a unit that wraps nothing has nothing to name; [`validate`] refuses it on anything
    /// that is not a component.
    #[serde(default, rename = "type", skip_serializing_if = "Option::is_none")]
    pub type_name: Option<String>,
    /// One line a reviewer reads: what this unit is for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provides: Option<String>,
    /// Drivers only: the bus it is reached through (`i2c`, `spi`, `uart`, `mipi-csi`, `gpio`…).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bus: Option<String>,
    /// Actors and stages only: the **components this unit uses**.
    ///
    /// The relationship a composition unit has to the framework-agnostic parts it wraps — an actor
    /// sampling `sps30`, a ramen source reading `camera`. Stated rather than implied, because it is
    /// half of what a reviewer checks ("`air_quality` wraps `rolling_average`") and because it is the
    /// only thing that makes a purely-internal component *referenced*
    /// (see [`validate`]'s last rule).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub uses: Vec<String>,
    /// Actors only: the message type it receives.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// Actors only: the state it holds between messages.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    /// Actors only: the units it posts to.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sends_to: Vec<String>,
    /// Stages only: the port it pulls from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pulls: Option<String>,
    /// Stages only: the port it pushes to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pushes: Option<String>,
    /// **Stages only: how often `main/` pumps this stage**, in milliseconds.
    ///
    /// A ramen chain is pumped from outside it, and the pump is a loop `main/` writes: it calls the
    /// source stage's `pump()` once per pass, and a pass runs the whole chain inline before it returns.
    /// The one number such a loop needs is its period — a reading once a second and a frame as fast as
    /// the camera delivers are two different products, not two different code paths — and the design is
    /// where a period belongs.
    ///
    /// It is stated on the stage the chain **starts** from (a stage with no `pulls` — `ramen_chain_source`
    /// in `crate::build::idf_projects` is the one function that answers which), and [`validate`] refuses
    /// it anywhere else: a stage with an in-port is called by whatever pushes into it, so a clock of its
    /// own is a second source of control contradicting the first.
    ///
    /// **Stating nothing is not a gap.** A pump with no period runs as fast as the chain does, which is
    /// exactly what a camera pump wants: `capture` in the worked insect-trap example has no period
    /// because the frames arrive at the camera's rate. `every_ms` is the number a *paced* product states.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub every_ms: Option<u32>,
    /// **Power facet**: the unit may sleep between messages, which is what makes a budget reachable.
    /// A unit that sleeps is woken by its [`wake`](Unit::wake); an always-on unit that sends to it is
    /// a composition that cannot run, which is a rule [`validate`] will hold.
    #[serde(default, skip_serializing_if = "is_false")]
    pub sleeps: bool,
    /// **Power facet**: what wakes a sleeping unit — `timer@1s`, `gpio@button`, `message`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wake: Option<String>,
    /// **Storage facet**: what the unit is *for* in the storage story — `buffer`, `medium`, `source`,
    /// `sink`. A `buffer` is a unit that holds data until another unit drains it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage_role: Option<String>,
    /// **Networking facet**: what the unit is *for* in the network story — `uplink`, `server`,
    /// `offline`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_role: Option<String>,
}

/// The board an application is built for: **which board** (a catalogue id), the silicon it carries,
/// its support package, and the abstraction the application is written against.
///
/// The three derived answers used to be the whole object, and that was one answer short: two boards
/// of one family share a chip *and* a BSP — the two ESP32-P4 boards this tree supports both declare
/// `bsp: waveshare/esp32_p4_platform` — so a design naming only `chip`/`bsp` named no board at all,
/// and its resources could not be resolved against the wiring of the board it would run on. `board`
/// is the missing answer: the catalogue id, which is what names one physical board.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardChoice {
    /// The **board**, as the catalogue names it — the `id` of a `boards/<id>.yaml` entry
    /// (`m5stack-core-s3`, `waveshare-esp32-p4-wifi6`).
    ///
    /// This is what a design's `resources` are resolved against: the board's `pins`, the parts it
    /// `devices`, the companions it `carries` and the capabilities it `realized`. `chip` and `bsp`
    /// are *derived* answers and cannot play that role — one chip serves several boards, and the BSP
    /// is already shared across a family.
    ///
    /// **Optional in the wire format, refused by the resolution that needs it.** A record written
    /// before this field existed still parses (so an old `SPIRE.application.json` opens), and a spec
    /// that declares no resources depends on no wiring, so it is complete without one. What cannot
    /// be answered without it — "is this part on a bus this board has, at an address nothing else
    /// holds?" — is asked in [`crate::build::board_compat`], which refuses a design that declares
    /// resources and names no board.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub board: String,
    /// `esp32s3`, `esp32p4`… — decides the compile target and the IDF version.
    pub chip: String,
    /// The BSP, as the registry names it (`espressif/m5stack_core_s3`, `waveshare/esp32_p4_nano`). It
    /// carries the pins and the dependency set, and it is written **verbatim** as a dependency key in
    /// the application's `main/idf_component.yml`.
    ///
    /// **Optional, and that is not laxity.** Most boards have no published BSP — the catalogue has
    /// `bsp:` on exactly one of ten — and an empty one means *Spire generates its own backend*, which
    /// is a real answer rather than a gap. Requiring it was how a board with none ended up with a
    /// hand-typed name, and a hand-typed name is a manifest key nobody validated.
    ///
    /// `default` so a caller that leaves the key out gets "none" rather than a parse failure; the field
    /// is still **serialized** when empty, because the review screen decodes it as a non-optional
    /// string and an omitted key would be an undecodable spec.
    #[serde(default)]
    pub bsp: String,
    /// The board **abstraction** the application is written against — `m5unified`, `bsp`, or empty for
    /// none. Free rather than an enum: these are vendor names, and a new one costs no code.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub hal: String,
    /// Raw `KEY=VALUE` lines this project's `sdkconfig.defaults` needs **beyond its target** — what the
    /// design itself decides for the silicon it will run on (a revision floor, say), written into the
    /// generated `sdkconfig.defaults` so a re-scaffold does not drop them.
    ///
    /// Here rather than in the board catalogue because the fact is **per project**: two applications on
    /// one board may target different silicon, and the revision a given unit carries is the unit's, not
    /// the model's. Empty — the shape every design without a statement has, and what a record written
    /// before this field existed reads as — means the design asks for nothing beyond `CONFIG_IDF_TARGET`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sdkconfig: Vec<String>,
}

/// How a declared [`Resource`] is reached by the composition.
///
/// The three answers are the three places the *code that talks to the part* can be, and they are not
/// interchangeable downstream: a `board` part is reached through the BSP or the board abstraction and
/// generates no component of its own; a `library` part is driven by a component of this project
/// (already in the library, or a stub the design asks to be written); a `published` one is driven by a
/// **managed dependency** the manifest resolves from the registry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ResourceVia {
    /// A part **of the board** — the BSP or the board abstraction above is what reaches it, so no
    /// component of this project drives it.
    Board,
    /// A part driven by a **component of the library** the application is built against: the one the
    /// design names, or the stub it asks to be written.
    Library,
    /// A part driven by a **published** component — a managed dependency of the application.
    Published,
}

/// One **resource**: a device the composition may reach, **declared** rather than invented.
///
/// This is the application's contribution to the layer between a board's capabilities and the units
/// that use them. An application does not invent hardware: it says which devices it composes against
/// (`name`), what each one **is** as the capabilities the vocabulary knows (`roles`), and where the
/// code that talks to it comes from ([`ResourceVia`], with the `bus`/`address` when it has them). Every
/// unit's `uses` then reaches a resource *declared here* — so a model that invents a sensor is refused
/// by the check rather than by the board, and the set a person reviews is the set the application has.
///
/// A resource is not a unit. A board's own part (`via: board`) has no component at all, and a part the
/// application adds (`via: library`/`published`) shares its name with the driver that drives it: one
/// device, one word, because that is what a `uses` speaks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resource {
    /// The word the composition speaks, and what a unit's `uses` names. Lower_snake, and the same word
    /// as its driver component's id when it has one.
    pub name: String,
    /// What the part **is**, as the capability paths the vocabulary knows (`sensing.particulate`,
    /// `media.touch`, `timekeeping.rtc`). A device may be more than one capability at once — the
    /// SHT20 is `sensing.temperature` *and* `sensing.humidity` — which is why this is a **list**: one
    /// device, one resource, every capability it provides. A name the vocabulary does not know is
    /// refused rather than read as "this application has none" — which is the whole reason the
    /// vocabulary exists.
    ///
    /// The wire shape is `roles: [...]`. A bare `role: "sensing.temperature"` is accepted as **sugar**
    /// for a one-element list, so a spec written before multi-role parts still parses.
    #[serde(alias = "role", default, deserialize_with = "de_roles")]
    pub roles: Vec<String>,
    /// Where the code that talks to it comes from — see [`ResourceVia`]. Absent is a problem
    /// [`validate`] states rather than a default, because the choice decides whether a component is
    /// designed at all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<ResourceVia>,
    /// The **wiring function** it is reached on (`grove.a`, `i2c_internal`) — a function of the board's
    /// `pins:`, not a protocol. A driver's own `bus` is the protocol it speaks; this is where the wires
    /// are, which is why the two are different fields that never disagree.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub bus: String,
    /// Its I²C address, when it has one. The one place a device's address is stated: the driver
    /// component takes a bus handle and knows no address, so the address lives here, in the one place
    /// that knows the product.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub address: String,
}

/// Read a resource's `roles` from either wire shape: the canonical `roles: [a, b]` list, or a bare
/// `role: "a"` — the older, single-capability form — as sugar for `[a]`.
///
/// The two are *one* field, not two: a device that is one capability is the common case, and reading
/// the scalar as a one-element list keeps every spec and fixture written before multi-role parts
/// valid, while the canonical output is always the list. A missing key is handled by `default`
/// (an empty list), which [`validate`] then refuses — a resource that names no capability.
fn de_roles<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum OneOrMany {
        One(String),
        Many(Vec<String>),
    }
    Ok(match OneOrMany::deserialize(deserializer)? {
        OneOrMany::One(role) => vec![role],
        OneOrMany::Many(roles) => roles,
    })
}

/// The **facets**: power, storage, networking and security, as *lenses* over the composition.
///
/// The composition is one body; a facet is a way of looking at it, not a second artifact. Power is
/// arithmetic and policy — a budget, and which units may sleep; storage, networking and security are
/// policy the composition has to hold. None of them is decided as a decomposition and none of them
/// lands anywhere of its own: a facet **converges into units**, which is why what a unit *does* for a
/// facet is an annotation on that unit (`Unit::sleeps`, `Unit::storage_role`, `Unit::network_role`)
/// and only the product-wide facts live in these blocks.
///
/// Every block is optional and every field is optional: an application that says nothing about power
/// has no power facet, which is a real answer rather than a gap.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PowerFacet {
    /// The energy budget, in mAh.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget_mah: Option<u32>,
    /// How long the composition must run on that budget.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_days: Option<u32>,
}

/// The **storage** facet: where the composition keeps things, and for how long.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageFacet {
    /// The medium — `sd`, `flash`, `nvs`, `ram`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub medium: Option<String>,
    /// How long it keeps them — `until_uploaded`, `7d`, `forever`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retention: Option<String>,
}

/// The **networking** facet: how the composition reaches the world, and how it is provisioned.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkFacet {
    /// The transport — `wifi`, `ethernet`, `ble`, `lora`, `cellular`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<String>,
    /// How the device is set up — `softap`, `ble`, `dhcp`, `static`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provision: Option<String>,
    /// The **wire contract** a phone talks to, when the transport is `ble`.
    ///
    /// A transport names the radio; it does not name what the product *advertises*. Left unsaid, the
    /// GATT service and its characteristics are a decision that lives nowhere — the design names the
    /// radio, the `ble` component provides the mechanism, and the UUIDs a phone must match are in
    /// neither. So the design states them here, and [`validate`] refuses a `transport: ble` that does
    /// not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ble: Option<BleFacet>,
}

/// The **wire contract of a BLE composition**: the one GATT service a phone discovers, and the
/// characteristics under it.
///
/// This is a *product* fact rather than a component's, which is why it lives in the composition and
/// not in `components/ble`: the library knows how to advertise a service and how to route a write to a
/// message; it cannot know that *this* product's live reading arrives on this UUID. Stated here, the
/// fill and the phone agree by construction; unstated, they agree by coincidence.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BleFacet {
    /// The **service** the peripheral advertises — optional only so a half-written contract *parses*
    /// and is then refused by [`validate`] with a sentence about the service, rather than by `serde`
    /// with a sentence about a missing field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<BleService>,
    /// The **characteristics** under it, in the order the design defines them. At least one: a service
    /// with nothing under it is a service no phone can do anything with.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub characteristics: Vec<BleCharacteristic>,
}

/// The **GATT service** a BLE composition advertises.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BleService {
    /// The service's **UUID** — a 16-/32-bit value (`0x181A`) or a 128-bit one
    /// (`xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx`). This is what a phone filters discovery by.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub uuid: String,
    /// A short human **name** a reviewer reads (`sen66-remote`), never a wire identifier.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
}

/// One **GATT characteristic**: a wire slot, the messages that flow through it, and which way.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BleCharacteristic {
    /// The characteristic's **name** as the design states it (`control`, `sample`) — the label a
    /// reviewer and the source refer to it by. Unique within the service.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// Its **UUID** — a 16-/32-bit or 128-bit value, as [`BleService::uuid`]. Unique within the
    /// service, because a phone addresses a characteristic by it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub uuid: String,
    /// Which way the messages flow: `write`/`read` is phone → device, `notify`/`indicate` is
    /// device → phone. Required — a wire slot that does not say which way it faces is a slot the fill
    /// has to guess at.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direction: Option<BleDirection>,
    /// The **messages** carried on this characteristic, by the id the design declares them with
    /// (`sample`, `start_sensing`). One characteristic may carry several — a `control` slot carries
    /// every command verb — and each has to be a message in `messages:`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub messages: Vec<String>,
}

/// Which way a characteristic carries its messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BleDirection {
    /// The phone reads a value the device holds.
    Read,
    /// The phone writes a value the device acts on.
    Write,
    /// The device pushes a value without the phone acknowledging it — the ordinary stream.
    Notify,
    /// The device pushes a value with an acknowledgement — reliable delivery on a lossy link.
    Indicate,
}

/// The **security** facet: the guarantees the composition must hold, named rather than assumed.
///
/// A list rather than a block of fields, because security here is a *policy* — `tls`, `secure_boot`,
/// `encrypted_nvs` — and a policy nobody can read off a list is a policy nobody checks.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecurityFacet {
    /// The guarantees the composition must hold.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requires: Vec<String>,
}

/// One **declaration** in the `messages:` block: the shape of a message, stated once.
///
/// An actor is *a message type* — one `struct`, one mailbox, one `on_message`. But the shape of that type
/// is a fact about whatever is at the other end of the edge (a device's reading, a frame, a screen's
/// report), so left alone it is written by hand in the fill, inside the stub the scaffold emits. This
/// block is where the design can **state it instead**, so the shape it decided is carried into the stub
/// rather than being re-decided there.
///
/// A declaration is one of two things, and one list holds both — the way [`Unit`] holds components, actors
/// and stages:
///
/// * a **type** — an `id` and its [`fields`](Self::fields): the members the generated `struct` declares,
///   each a `name` and a `type` **carried verbatim**. The `type` is a *hint, not a checked type*: only
///   the field's `name` — a bare identifier, unique within its type — and the declaration's own `id` are
///   validated, because a schema that policed C++ types would either invent a type system or refuse the
///   design's own words for the thing it is describing.
/// * a **set** — an `id` and its [`kinds`](Self::kinds): the several kinds an actor receives, stated as a
///   list. Each kind is a **shared type** the scaffold declares (one `struct` each, in
///   `components/messages/`), and the set itself becomes the `std::variant` of them — so a multi-kind
///   inbox is still `spire::Actor<messages::Supervision>`, one mailbox, dispatching on which kind arrived.
///
/// Both are **shared**, which is why this is a **top-level block** rather than a field on the actor: a
/// type is named by an actor's `message`, by a stage's port, or by a set's `kinds` — the type belongs to
/// the edge rather than to either end of it — and two actors that receive the same kind name one type.
///
/// A declaration may state **neither**: an `id` alone is a **declared stub**, a name the design states
/// outright and the fill writes, exactly as an undeclared bare message is.
///
/// A single-kind message needs no set: `message: Tick` states it directly, and the scaffold writes one
/// `struct`. [`validate`] refuses a set of fewer than two kinds — `message: <kind>` is the shorter way to
/// say one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageDecl {
    /// The declaration's **id** — the name an actor's `message` refers to it by, and the name of the C++
    /// type the scaffold derives (`Reading` becomes `messages::Reading`, `supervision` becomes
    /// `messages::Supervision`).
    pub id: String,
    /// The kinds that make up a **set**, in the order they are declared — the order of the variant's
    /// alternatives, which is also the order the scaffold writes the structs in. Empty for a **type**.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kinds: Vec<String>,
    /// The **fields** of a **type**, in the order they are declared — the members of the generated
    /// `struct`, each written with the `///` a person gave it. Empty for a set, and for a declared stub.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<MessageField>,
    /// One line a reviewer reads: what this message carries, and what an actor does with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// One **field** of a message **type**, as the design declares it.
///
/// A design states a field in one line — `{ name: pm_2_5, type: uint16, description: … }` — and the
/// scaffold writes it into the struct: the `name` a member, the `description` a `///` above it, and the
/// `type` **verbatim**. See [`MessageDecl`] for why the type is a hint rather than a checked type.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageField {
    /// The field's **name** — the member of the generated `struct`, and the one thing about a field a
    /// schema can check: a bare identifier, unique within its type.
    pub name: String,
    /// The field's **type**, carried **verbatim** into the stub — `uint16`, `float`,
    /// `enum(tap, long_press)`. Deliberately unchecked: it names the fact about the device, the protocol
    /// or the screen at the other end, which the fill owns and the design only states.
    #[serde(default, rename = "type", skip_serializing_if = "Option::is_none")]
    pub r#type: Option<String>,
    /// One line a reviewer reads: what this field carries, as the comment above it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// The application, decided.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplicationSpec {
    /// The application in **English**: what it is for and what it does, in the person's own words.
    ///
    /// This is the half of a composition that is not a graph: a `composition.spire` a person hand-authors
    /// carries both, so the structure and the sentence that explains it cannot drift apart in two files.
    /// It is **prose, not machinery** — carried verbatim into the generated code (the header of `main/`
    /// and of each unit) so a person codes against their own sentence rather than a paraphrase, and
    /// deliberately **not read by [`validate`]**: a rule over free text would be a rule over nothing.
    /// What must *not* live here is computation — a guard, an arithmetic step, a page transition — which
    /// belongs in the unit's code in the language that has to run it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    pub framework: ApplicationFramework,
    /// One line, for the person confirming the choice.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub justification: String,
    pub board: BoardChoice,
    /// The **resources** this application declares: the devices it may reach. Every unit's `uses`
    /// reaches one of these, so a device nobody declared is a device this application does not have —
    /// which is the rule that makes "nothing invented" checkable rather than a hope. See [`Resource`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resources: Vec<Resource>,
    /// The **messages** this application declares: the shape of each message it states, and the inboxes
    /// that take more than one kind of message. Empty for the ordinary case, where every type is written
    /// by hand in the fill. An actor's `message`, a stage's port and a set's `kinds` all **refer** to a
    /// declaration by its id: a **set** becomes the composite `std::variant` of its kinds, a **type** the
    /// `struct` of its fields, and a name the design does not declare stays a **stub** the fill writes.
    /// See [`MessageDecl`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub messages: Vec<MessageDecl>,
    pub units: Vec<Unit>,
    /// `from -> to`, by unit id. Stated rather than derived from `sends_to`, because the edges *are*
    /// what a reviewer checks — and because a stage has no `sends_to` to derive them from.
    #[serde(default)]
    pub wiring: Vec<String>,
    /// The **power** facet, when the composition has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub power: Option<PowerFacet>,
    /// The **storage** facet, when the composition has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage: Option<StorageFacet>,
    /// The **networking** facet, when the composition has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<NetworkFacet>,
    /// The **security** facet, when the composition has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub security: Option<SecurityFacet>,
}

impl ApplicationSpec {
    /// The unit with this id, if the spec has one.
    fn unit(&self, id: &str) -> Option<&Unit> {
        self.units.iter().find(|u| u.id == id)
    }

    /// A unit's id as a key — the identity a wiring edge and a `uses` refer to.
    fn ids(&self) -> BTreeSet<&str> {
        self.units.iter().map(|u| u.id.as_str()).collect()
    }

    /// The resource with this name, if the spec declares one — what a `uses` is checked against.
    fn resource(&self, name: &str) -> Option<&Resource> {
        self.resources.iter().find(|r| r.name == name)
    }

    /// The message-**set** an actor's `message` names, if it names one.
    ///
    /// Matched on the **normalised** C++ name, because that is the name the scaffold writes and the name
    /// the membership test is really about: `supervision` and `Supervision` are one set. **Only a
    /// declaration with `kinds` is a set**: a *type* of the same name is not one, because `message:
    /// Reading` means the bare type rather than a `std::variant` of one alternative — and a `message`
    /// that matches no set is a kind, which is the ordinary single-kind form rather than an error.
    pub(crate) fn message_set(&self, message: &str) -> Option<&MessageDecl> {
        let name = message_type_name(message);
        if name.is_empty() {
            return None;
        }
        self.messages
            .iter()
            .find(|decl| !decl.kinds.is_empty() && message_type_name(&decl.id) == name)
    }

    /// The declaration with this **normalised** name, if the design states one — a type, a set or a
    /// declared stub.
    ///
    /// What the scaffold reads to write a type's real members instead of an empty stub: the fields, in
    /// the order the design gave them, and the sentence that leads that type's doc comment.
    pub(crate) fn message_decl(&self, name: &str) -> Option<&MessageDecl> {
        if name.is_empty() {
            return None;
        }
        self.messages
            .iter()
            .find(|decl| message_type_name(&decl.id) == name)
    }
}

/// Read the model's answer.
///
/// The model returns **JSON** — the same shape the other prompts in this codebase ask for, and for the
/// same reason: a step that can be parsed is a step a tool can check, and `serde` names the field that
/// is wrong when it is. What this deliberately does *not* do is validate: a spec that parses and does
/// not validate is the normal intermediate state, and [`validate`] is a separate answer so a reviewer
/// (or a repair round) sees all of a spec's problems at once rather than one parse error at a time.
pub fn parse_spec(text: &str) -> Result<ApplicationSpec, String> {
    // Models fence their JSON, and a fence is a formatting habit rather than a different answer — so
    // the fence is stripped here rather than being reported as a parse failure about a backtick.
    let trimmed = text.trim();
    let body = trimmed
        .strip_prefix("```json")
        .or_else(|| trimmed.strip_prefix("```"))
        .map(|rest| rest.trim_end_matches("```").trim())
        .unwrap_or(trimmed);
    serde_json::from_str(body).map_err(|e| {
        format!(
            "the application spec did not parse: {e}. It is JSON of the form {{framework, board, \
             units, wiring}} — see the design request for the exact fields."
        )
    })
}

/// Read a `composition.spire` — the same [`ApplicationSpec`], authored as a **project file**.
///
/// The composition is a file a person opens and edits, so it is **YAML**: the one format here that
/// carries comments (the JSON
/// [`APPLICATION_FILE`](crate::build::idf_projects::APPLICATION_FILE) cannot), that a person can
/// hand-format, and that `serde` already reads elsewhere in this codebase. JSON is a **subset** of
/// YAML, so a fence-wrapped JSON answer parses here too — which keeps a model's output valid when it
/// returns the spec in the shape it always has.
///
/// The parser is strict and it is `serde`'s: a field of the wrong type, an unknown variant or a
/// misindented block is refused, and `serde_yaml` names the line and column. A composition that is
/// not syntactically correct is not a composition, and must not be scaffolded from — which is the
/// whole reason this is a file rather than a value in a wizard.
pub fn parse_composition(text: &str) -> Result<ApplicationSpec, String> {
    // The same fence habit the JSON reader forgives, for the same reason: a fence is formatting, not
    // a different answer.
    let trimmed = text.trim();
    let body = trimmed
        .strip_prefix("```yaml")
        .or_else(|| trimmed.strip_prefix("```json"))
        .or_else(|| trimmed.strip_prefix("```"))
        .map(|rest| rest.trim_end_matches("```").trim())
        .unwrap_or(trimmed);
    serde_yaml::from_str(body).map_err(|e| {
        format!(
            "the composition did not parse: {e}. It is YAML of the form {{framework, board, units, \
             wiring}} — see `composition.spire` in the project, and note that kinds, roles and \
             sources are lowercase (`actors`, `component`, `driver`, `stub`)."
        )
    })
}

/// The seven rules — every one of them a failure that would otherwise reach the compiler or a board.
///
/// Returns every problem rather than the first, because a spec is repaired in one pass: a model (or a
/// person) told all of them at once fixes them together, and one told a rule at a time spends six
/// rounds finding out where it went wrong.
pub fn validate(spec: &ApplicationSpec) -> Result<(), Vec<String>> {
    let mut problems: Vec<String> = Vec::new();
    let ids = spec.ids();

    if spec.units.is_empty() {
        problems.push(
            "the spec has no units — an application is a composition, and this composes nothing"
                .into(),
        );
    }

    // 1. One framework, every unit the kind that framework implies, and **one unit per id**.
    let expected = spec.framework.unit_kind();
    for unit in &spec.units {
        let ok = match unit.kind {
            // A component is the one kind both frameworks share; it is agnostic by construction.
            UnitKind::Component => true,
            kind => kind == expected,
        };
        if !ok {
            problems.push(format!(
                "'{}' is a {} unit in a {} application — one framework per application, and {}. \
                 Mixed applications are deliberately not supported yet.",
                unit.id,
                unit_kind_str(unit.kind),
                spec.framework.as_str(),
                if spec.framework == ApplicationFramework::Actors {
                    "an actors application has no dataflow stages"
                } else {
                    "a ramen application has no actors"
                }
            ));
        }
    }
    // Identity is what the wiring, `uses` and `sends_to` are *by*, so two units with
    // one id make every one of those ambiguous — and `unit(id)` would answer with the first, so the
    // spec would read as though the second did not exist.
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    for unit in &spec.units {
        if !seen.insert(unit.id.as_str()) {
            problems.push(format!(
                "'{}' is declared twice — an id is what the wiring, `uses` and \
                 `sends_to` refer to, so two units cannot share one",
                unit.id
            ));
        }
    }

    // 2. Every actor states its message; every stage states a port; and the message-sets hold
    //    together.
    for unit in &spec.units {
        match unit.kind {
            UnitKind::Actor => {
                if unit.message.as_deref().unwrap_or("").trim().is_empty() {
                    problems.push(format!(
                        "'{}' is an actor with no message — an actor *is* a message type, and the \
                         compile cannot infer one (`spire::Actor` is templated on it)",
                        unit.id
                    ));
                }
            }
            // One port or two: a *source* stage (a frame pump reading a camera) has only `pushes`, and
            // a *sink* (the stage acting on the flow's last value) has only `pulls`. A stage with
            // neither is not a stage, it is a unit nobody can place in the chain.
            UnitKind::Stage => {
                let has_pull = !unit.pulls.as_deref().unwrap_or("").trim().is_empty();
                let has_push = !unit.pushes.as_deref().unwrap_or("").trim().is_empty();
                if !has_pull && !has_push {
                    problems.push(format!(
                        "'{}' is a stage with no ports — a ramen stage is defined by what it pulls or \
                         what it pushes, and one with neither is nowhere in the chain",
                        unit.id
                    ));
                }
                // A **period is the pump's**, and the pump drives the stage the chain starts from: a
                // stage with an in-port is called by whatever pushes into it, on the producer's own
                // stack, so a clock of its own is a second source of control that contradicts the first.
                // Refused rather than ignored — an ignored `every_ms` is a number somebody meant.
                if unit.every_ms.is_some() && has_pull {
                    problems.push(format!(
                        "'{}' states `every_ms` and a `pulls` — a stage with an in-port is called by \
                         what pushes into it, so a period there is a clock the chain cannot honour. \
                         State `every_ms` on the stage the chain starts from (the one with only a \
                         `pushes`)",
                        unit.id
                    ));
                }
                // A pump with **no** period runs flat out, which is what a camera wants; `0` is the
                // number that means that, said twice and less clearly.
                if unit.every_ms == Some(0) {
                    problems.push(format!(
                        "'{}' states `every_ms: 0` — a pump with no period runs as fast as the chain \
                         does, and that is what stating **no** `every_ms` says. Zero is not a period",
                        unit.id
                    ));
                }
            }
            UnitKind::Component => {}
        }
    }

    // 2b. **`every_ms` is the pump's**, and a pump is one loop: a period stated by something that is not
    // a stage is a period nothing reads, and two periods are two answers to one question ("how often is
    // the chain pumped?") — the design has to give one, on the stage it means to pump.
    let pumped: Vec<&Unit> = spec
        .units
        .iter()
        .filter(|unit| unit.every_ms.is_some())
        .collect();
    for unit in &pumped {
        if unit.kind != UnitKind::Stage {
            problems.push(format!(
                "'{}' states `every_ms` and is a {} — a period is the pump's: it is how often `main/`'s \
                 loop calls the stage a ramen chain starts from, and no other kind of unit is called by \
                 a clock",
                unit.id,
                unit_kind_str(unit.kind)
            ));
        }
    }
    if pumped.len() > 1 {
        problems.push(format!(
            "{} units state `every_ms` ({}) — one chain is pumped by one loop, so there is one period: \
             keep it on the stage the chain starts from",
            pumped.len(),
            pumped
                .iter()
                .map(|unit| unit.id.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }

    // The messages a design declares, held together: one id, a shape that is **one** of the two — a set
    // of kinds or a type of fields — and nothing that makes one C++ name mean two things. A
    // declaration's id is the name an actor's `message` refers to it by, and the name of the C++ type
    // the scaffold derives from it: the `std::variant` of a set's kinds, the `struct` of a type's fields.
    let mut decl_ids: BTreeSet<String> = BTreeSet::new();
    // The **sets** among them, by normalised id, for the one-namespace rule below: a set becomes a
    // `std::variant` alias where every other name here becomes a `struct`, and only that pair can
    // collide.
    let mut set_ids: BTreeSet<String> = BTreeSet::new();
    for decl in &spec.messages {
        let id = message_type_name(&decl.id);
        if id.is_empty() {
            problems.push(
                "a message has no `id` — the id is the name an actor's `message` refers to it by, and \
                 the name of the C++ type the scaffold derives from it (`supervision` becomes \
                 `Supervision`)"
                    .into(),
            );
            continue;
        }
        // An id is what a `message` resolves by, so two declarations sharing one would make every
        // `message` that names it ambiguous — and `message_set` and `message_decl` answer with the
        // first, so the second would read as though it were not declared.
        if !decl_ids.insert(id.clone()) {
            problems.push(format!(
                "the message '{}' is declared twice — an id is what an actor's `message` refers to, \
                 so two declarations cannot share one",
                decl.id
            ));
        }
        // A declaration is a **set** or a **type**, never both: a set becomes a `std::variant` and a type
        // a `struct`, and one id cannot be both shapes. Stating both asks the scaffold to pick one.
        if !decl.kinds.is_empty() && !decl.fields.is_empty() {
            problems.push(format!(
                "the message '{}' declares both `kinds` and `fields` — a declaration is one or the \
                 other: a **set** (`kinds: [Reading, Command]`) becomes a `std::variant`, and a \
                 **type** (`fields: [...]`) a `struct`",
                decl.id
            ));
        }
        // A **set** is a `std::variant` of the kinds it names, and the only kind of declaration that
        // becomes an *alias* — which is why it alone is recorded for the one-namespace rule below.
        if !decl.kinds.is_empty() {
            set_ids.insert(id.clone());
            // A set is for the actor that receives *more than one* kind of message. One kind is not a
            // set, and writing it as one asks the scaffold for a `std::variant` of a single alternative
            // that `message: <kind>` already says without it.
            if decl.kinds.len() < 2 {
                problems.push(format!(
                    "the message-set '{}' names {} kind(s) — a set is the *several* kinds one actor \
                     receives (`kinds: [Reading, Command, Heartbeat]`), and a single kind is written \
                     `message: <kind>` directly",
                    decl.id,
                    decl.kinds.len()
                ));
            }
            let mut kinds: BTreeSet<String> = BTreeSet::new();
            for kind in &decl.kinds {
                let name = message_type_name(kind);
                if name.is_empty() {
                    problems.push(format!(
                        "the message-set '{}' names a kind '{}' that is not a name — a kind is the \
                         word for one thing the actor receives (`Reading`), and it becomes a `struct`",
                        decl.id, kind
                    ));
                    continue;
                }
                if !kinds.insert(name) {
                    problems.push(format!(
                        "the message-set '{}' names the kind '{}' twice — `kinds` is a list of \
                         distinct kinds, and two entries that mean one name are one kind written twice",
                        decl.id, kind
                    ));
                }
            }
        }
        // A **type** is a `struct` of members, and the members are the one part of it a schema can hold:
        // each `name` is the member the compiler will see, and no two of them are one member written
        // twice. The `type` itself is deliberately **not** read — see [`MessageDecl`].
        let mut members: BTreeSet<String> = BTreeSet::new();
        for field in &decl.fields {
            let name = field.name.trim();
            if !is_field_name(name) {
                problems.push(format!(
                    "the message '{}' declares a field '{}' that is not a name — a field is a member \
                     of the generated `struct`, so it is a bare identifier (`pm_2_5`)",
                    decl.id, field.name
                ));
                continue;
            }
            if !members.insert(name.to_string()) {
                problems.push(format!(
                    "the message '{}' declares the field '{}' twice — `fields` is a list of distinct \
                     members, and two that mean one name are one field written twice",
                    decl.id, field.name
                ));
            }
        }
    }
    // **One namespace.** A set becomes a `std::variant` under its id, and every other name here becomes a
    // `struct` — the kinds, each bare actor `message`, each stage's port value. So a set whose id
    // normalises to one of those would declare the same name twice, once a struct and once an alias, and
    // the actor that named the other would be built against a type of the wrong shape. A kind reused as a
    // bare message is *not* a collision: that is the sharing a set exists for.
    let struct_names: BTreeSet<String> = spec
        .messages
        .iter()
        .flat_map(|decl| decl.kinds.iter().map(|kind| message_type_name(kind)))
        .chain(spec.units.iter().flat_map(|unit| {
            let named: Vec<String> = match unit.kind {
                UnitKind::Actor => vec![message_type_name(
                    unit.message.as_deref().unwrap_or_default(),
                )],
                UnitKind::Stage => vec![
                    message_type_name(unit.pulls.as_deref().unwrap_or_default()),
                    message_type_name(unit.pushes.as_deref().unwrap_or_default()),
                ],
                UnitKind::Component => Vec::new(),
            };
            named
                .into_iter()
                .filter(|name| !name.is_empty() && !set_ids.contains(name))
                .collect::<Vec<String>>()
        }))
        .collect();
    for decl in &spec.messages {
        let id = message_type_name(&decl.id);
        // Only a **set** can collide. It is the one declaration that becomes an *alias* (`set_ids` holds
        // them), and `struct_names` is the round of `struct`s it must not be confused with. A declared
        // **type** is a `struct` under its own id by definition — an actor that says `message: Reading`
        // names the very `struct` the declaration states, which is the sharing the block exists for.
        if !decl.kinds.is_empty() && !id.is_empty() && struct_names.contains(&id) {
            problems.push(format!(
                "the message-set '{}' is named for a type the design already declares — a set becomes \
                 `messages::{}`, a `std::variant`, and a kind, a bare message or a port value of that \
                 name is a `struct`; one name cannot be both. Rename the set",
                decl.id, id
            ));
        }
    }

    // 3. Every edge resolves; wiring connects *composition*, and `uses` reaches a component — or a
    // resource this spec declares, which is how a unit names a part of the board.
    for edge in &spec.wiring {
        match parse_edge(edge) {
            Some((from, to)) => {
                for end in [from, to] {
                    match spec.unit(end) {
                        None => problems.push(format!(
                            "the wiring names '{end}', which is not a unit — every edge has to \
                             resolve, or the composition has a hole in it"
                        )),
                        // The rule that keeps a component framework-agnostic: a driver is *used* by a
                        // unit, never wired into the dataflow or sent to. Wire it and it has ports,
                        // and ports are the framework's.
                        Some(unit) if unit.kind == UnitKind::Component => problems.push(format!(
                            "the wiring connects '{end}', which is a component — a component has no \
                             ports and no mailbox. Wire the unit that *uses* it, and let that unit \
                             list '{}' in its `uses`",
                            end
                        )),
                        Some(_) => {}
                    }
                }
            }
            None => problems.push(format!(
                "'{edge}' is not an edge: write them as `from -> to`, by unit id"
            )),
        }
    }
    for unit in &spec.units {
        for target in &unit.sends_to {
            if !ids.contains(target.as_str()) {
                problems.push(format!(
                    "'{}' sends to '{target}', which is not a unit",
                    unit.id
                ));
            }
        }
        for used in &unit.uses {
            match spec.unit(used) {
                Some(component) if component.kind == UnitKind::Component => {}
                Some(_) => problems.push(format!(
                    "'{}' uses '{used}', which is not a component — a unit *uses* the \
                     framework-agnostic parts and talks to the others through the wiring",
                    unit.id
                )),
                // A `uses` that names no unit may still name a **declared resource**: a part of the
                // board (`display`, `touch`, `rtc`) has no component of this project, and reaching it
                // is a `uses` like any other. Naming a device nobody declared is the refusal — an
                // application composes against the hardware it has, not the hardware it wishes for.
                None if spec.resource(used).is_some() => {}
                None => problems.push(format!(
                    "'{}' uses '{used}', which is neither a component in this spec nor a resource it \
                     declares — declare the device in `resources` first (its `name` is what a `uses` \
                     speaks), because a unit cannot reach hardware this application does not have",
                    unit.id
                )),
            }
        }
    }
    if spec.framework == ApplicationFramework::Ramen {
        if let Some(cycle) = find_cycle(spec) {
            problems.push(format!(
                "the dataflow has a cycle ({}). ramen pushes synchronously, so a cycle is unbounded \
                 recursion on one stack rather than a loop — which is what the actor framework is for",
                cycle.join(" -> ")
            ));
        }
    }

    // 4. A component is framework-agnostic, and its role decides what it may carry.
    for unit in &spec.units {
        let stated_type = unit.type_name.as_deref().map(str::trim).unwrap_or_default();
        if unit.kind != UnitKind::Component {
            // A **type** is a component's own name — the class its header declares — so a unit that is not
            // one states none: an actor is written against the types its design gives it (its message, its
            // ports), and one that names a class for itself names a class nothing declares.
            if !stated_type.is_empty() {
                problems.push(format!(
                    "'{}' states a `type`, and a type is a component's own — a {} is written against the \
                     types its design gives it (its `message`, its ports), never one it names for itself",
                    unit.id,
                    unit_kind_str(unit.kind)
                ));
            }
            continue;
        }
        if !stated_type.is_empty()
            && !(stated_type.contains("::") && stated_type.split("::").all(is_field_name))
        {
            problems.push(format!(
                "'{}' states the type '{stated_type}', which is not a qualified class name — a component's \
                 `type` is what a caller writes, so it carries its namespace \
                 (`rolling_average::RollingAverage`): a bare `RollingAverage` names a class that may \
                 belong to another component entirely",
                unit.id
            ));
        }
        if unit.role.is_none() {
            problems.push(format!(
                "'{}' is a component with no role: `driver` (one device on a bus) or `library` (pure \
                 code), which is what decides its skeleton and its test",
                unit.id
            ));
        }
        match unit.role {
            Some(ComponentRole::Driver) => {
                // A **published** driver is resolved from the registry, not written here: its bus is
                // the registry component's own business, so the design is not asked for one.
                if unit.source != Some(UnitSource::Published)
                    && unit.bus.as_deref().unwrap_or("").trim().is_empty()
                {
                    problems.push(format!(
                        "'{}' is a driver with no bus — a protocol written for the wrong bus never \
                         compiles, so the bus is a device fact the spec has to state",
                        unit.id
                    ));
                }
            }
            Some(ComponentRole::Library) if unit.bus.is_some() => {
                problems.push(format!(
                    "'{}' is a library with a bus — a component that names no device has none, \
                     and a bus here would be a contract that lies",
                    unit.id
                ));
            }
            _ => {}
        }
        // The **source** and the registry name agree with each other. A published component *is* a
        // managed dependency, so it has to say which one — and the two local sources must not carry a
        // registry name, because that would promise a dependency that is not one.
        match unit.source {
            Some(UnitSource::Published)
                if unit.registry.as_deref().unwrap_or("").trim().is_empty() =>
            {
                problems.push(format!(
                    "'{}' is published but names no registry component — a published unit is a \
                     dependency the application declares, so it has to carry the `namespace/name` \
                     the registry knows it by (for example `espressif/esp_lcd_st7701`)",
                    unit.id
                ));
            }
            Some(UnitSource::Existing) | Some(UnitSource::Stub) if unit.registry.is_some() => {
                problems.push(format!(
                    "'{}' carries a registry name but its source is not `published` — a registry \
                     name means the component comes from the registry, so either the source is \
                     `published` or the registry name is a mistake",
                    unit.id
                ));
            }
            _ => {}
        }
        // The whole point of the framework axis: a component that carries composition has stopped
        // being reusable in an application that chose the other framework.
        if unit.message.is_some()
            || unit.state.is_some()
            || unit.pulls.is_some()
            || unit.pushes.is_some()
            || !unit.sends_to.is_empty()
            || !unit.uses.is_empty()
        {
            problems.push(format!(
                "'{}' is a component carrying composition (message/state/ports/sends_to/uses). A \
                 component holds a device or an algorithm; *how it is driven* is the application's — \
                 the rule that keeps it usable under either framework",
                unit.id
            ));
        }
    }

    // 5. Every driver the application has is **declared**: a driver's bus and address live in a
    // `resources` entry of the driver's own name (`via: library`/`published`). That is the one place
    // they are stated, so a driver with no such resource would be a device reached by a `uses` but
    // with nowhere its address is written down.
    for unit in &spec.units {
        if unit.kind == UnitKind::Component && unit.role == Some(ComponentRole::Driver) {
            let declared = spec.resources.iter().any(|resource| {
                resource.name == unit.id
                    && matches!(
                        resource.via,
                        Some(ResourceVia::Library | ResourceVia::Published)
                    )
            });
            if !declared {
                problems.push(format!(
                    "the driver '{}' is not declared as a resource — a driver's bus and address live \
                     in a `resources` entry of its own name (`via: library`/`published`), which is the \
                     one place they are stated",
                    unit.id
                ));
            }
        }
    }

    // 6. Nothing invented and unused.
    let referenced: BTreeSet<&str> = spec
        .wiring
        .iter()
        .filter_map(|e| parse_edge(e))
        .flat_map(|(from, to)| [from, to])
        .chain(
            spec.units
                .iter()
                .flat_map(|u| u.sends_to.iter().map(String::as_str)),
        )
        .chain(
            spec.units
                .iter()
                .flat_map(|u| u.uses.iter().map(String::as_str)),
        )
        .collect();
    for unit in &spec.units {
        if !referenced.contains(unit.id.as_str()) {
            problems.push(format!(
                "'{}' is referenced by no wiring edge, no `sends_to` and no `uses` — an invented \
                 unit nobody uses is either a mistake or work that belongs to another spec",
                unit.id
            ));
        }
    }
    // A message declaration is referenced the way a unit is: a **set** by an actor's `message`, and a
    // **type** — or a declared stub — wherever a message name is used at all: an actor's mailbox, a
    // stage's port, or one kind of a set. One that nothing uses states a type nothing can be sent, which
    // is invented, like a unit nobody wires.
    for decl in &spec.messages {
        let id = message_type_name(&decl.id);
        if id.is_empty() {
            continue; // Refused above, for having no id for anything to name.
        }
        let received = spec.units.iter().any(|unit| {
            unit.kind == UnitKind::Actor
                && message_type_name(unit.message.as_deref().unwrap_or_default()) == id
        });
        if !decl.kinds.is_empty() {
            if !received {
                problems.push(format!(
                    "the message-set '{}' is named by no actor's `message` — a set is what an actor \
                     receives, so one nobody receives is either a mistake or belongs to another spec",
                    decl.id
                ));
            }
            continue;
        }
        // A **type** is shared, which is what the block is for: the three ways a design uses one are the
        // actor that receives it (or the set that carries it as one of its kinds), and the stage that
        // moves it along an edge.
        let carried = spec
            .messages
            .iter()
            .any(|other| other.kinds.iter().any(|kind| message_type_name(kind) == id));
        let ported = spec.units.iter().any(|unit| {
            let ports = [unit.pulls.as_deref(), unit.pushes.as_deref()];
            unit.kind == UnitKind::Stage
                && ports
                    .iter()
                    .any(|port| message_type_name(port.unwrap_or_default()) == id)
        });
        if !received && !carried && !ported {
            problems.push(format!(
                "the message '{}' is declared and used by nothing — a type no actor receives, no stage \
                 carries and no set names is either a mistake or belongs to another spec",
                decl.id
            ));
        }
    }

    // 7. The declared resources hold together: one name for one part, a capability the vocabulary
    // knows, a source that agrees with the composition, and nothing invented.
    let mut declared: BTreeSet<&str> = BTreeSet::new();
    for resource in &spec.resources {
        if !is_identifier(resource.name.trim()) {
            problems.push(format!(
                "'{}' is not a resource name — it is the word a unit's `uses` speaks, so it is a bare \
                 lower_snake identifier (`sps30`, `rtc`)",
                resource.name
            ));
        }
        // A name is what a `uses` resolves *by*, so two resources sharing one would make every `uses`
        // of it ambiguous — and `resource(name)` would answer with the first, so the second would read
        // as though it were not declared.
        if !declared.insert(resource.name.as_str()) {
            problems.push(format!(
                "'{}' is declared twice — a resource name is what a `uses` refers to, so two resources \
                 cannot share one",
                resource.name
            ));
        }
        // The roles are the declaration's whole point: an application says what it needs *by
        // capability*, and each role names one. A resource with none names nothing; a name the
        // vocabulary does not know is a **misspelling** here exactly as it is on a board — the
        // difference between a new thing and a typo is that someone named the former.
        if resource.roles.is_empty() {
            problems.push(format!(
                "the resource '{}' names no capability — `\"roles\"` is what the device *is* \
                 (`sensing.temperature`, `timekeeping.rtc`, and both for a part that is more than one), \
                 and a device nobody can reach by requirement is one no unit can use",
                resource.name
            ));
        }
        for role in &resource.roles {
            if !crate::capability_vocabulary::is_known_path(role.trim()) {
                problems.push(format!(
                    "the resource '{}' claims the capability '{}', which is not one the vocabulary \
                     knows — a role is a capability path (`sensing.particulate`, `timekeeping.rtc`), \
                     and one nobody named is a typo rather than a new thing",
                    resource.name, role
                ));
            }
        }
        // The driver, if the application drives this part itself: the component whose `id` *is* the
        // resource name, and whose role has to be `driver` because a device is reached through a bus.
        let driver = spec.units.iter().any(|unit| {
            unit.id == resource.name
                && unit.kind == UnitKind::Component
                && unit.role == Some(ComponentRole::Driver)
        });
        // Any unit at all sharing the name — which a `board` resource may not have: the word then means
        // two things, and because a `uses` resolves a unit before a resource, the *unit* is what it
        // would reach, silently shadowing the part.
        let shadowing = spec.units.iter().any(|unit| unit.id == resource.name);
        match resource.via {
            None => problems.push(format!(
                "the resource '{}' does not say how it is reached — `\"via\"` is `board` (a part of the \
                 board), `library` (a driver this project has or writes) or `published` (a managed \
                 dependency), and the choice decides whether a component is designed at all",
                resource.name
            )),
            // The board reaches it, so the word belongs to the part: a unit of the same name would be
            // reached instead of it, and a part the board already drives needs no component of ours.
            Some(ResourceVia::Board) if shadowing => problems.push(format!(
                "the resource '{}' is `via: board` and the spec also has a unit of that name — the word \
                 means the board's part, and since a `uses` resolves a unit before a resource, '{}' \
                 would reach the unit and never the part. Name the unit after what it does — or declare \
                 this resource `library`/`published` if that unit really is its driver",
                resource.name, resource.name
            )),
            // A part this application drives needs the driver that drives it: the component is where
            // the protocol lives, and its id is the name the resource is declared by.
            Some(ResourceVia::Library | ResourceVia::Published) if !driver => problems.push(format!(
                "the resource '{}' is `via: {}` but no driver component of that name is in the spec — \
                 a `library`/`published` resource *is* its driver's id, so that component has to be \
                 designed too",
                resource.name,
                if resource.via == Some(ResourceVia::Published) { "published" } else { "library" }
            )),
            _ => {}
        }
    }

    // Every declared resource has exactly **one owner** — the unit whose `uses` names it, which is the
    // actor that holds it in its state. A resource nobody owns was declared for nothing; a resource two
    // units own is *shared*, which the actor model forbids: a device has one driver and one place its
    // state lives, so every other unit reaches it by messaging that owner, never by using it too. A
    // `library`/`published` resource shares its name with its driver component, so this one check covers
    // a board part (used directly) and an added part (used through its driver) alike.
    for resource in &spec.resources {
        let owners: Vec<&str> = spec
            .units
            .iter()
            .filter(|unit| unit.uses.iter().any(|used| used == &resource.name))
            .map(|unit| unit.id.as_str())
            .collect();
        match owners.len() {
            0 => problems.push(format!(
                "the resource '{}' is declared but no unit uses it — a resource is owned by one actor, \
                 which holds it in its state, so declare only the devices a unit will reach",
                resource.name
            )),
            1 => {}
            _ => problems.push(format!(
                "the resource '{}' is used by {} units ({}) — a resource has one owner, the actor that \
                 holds it in its state; every other unit reaches it by messaging that owner, not by \
                 using it itself",
                resource.name,
                owners.len(),
                owners.join(", ")
            )),
        }
    }

    // 9. A **BLE composition states its wire contract** — the service a phone discovers and the
    //    characteristics it talks to. Kept in its own function because it is a second subject (the
    //    wire) with its own vocabulary, and `validate` is already long enough to lose a reader.
    validate_ble_contract(spec, &mut problems);

    finish(problems)
}

/// A unit kind as it is written in a spec, for a message a person reads.
fn unit_kind_str(kind: UnitKind) -> &'static str {
    match kind {
        UnitKind::Component => "component",
        UnitKind::Actor => "actor",
        UnitKind::Stage => "stage",
    }
}

/// Is `text` a **Bluetooth UUID** — a 16-/32-bit value (`0x181A`, `0x0000181A`) or a 128-bit one
/// (`xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx`)?
///
/// The *shape* is checked here, and deliberately the wire's shape rather than a canonical spelling: a
/// phone matches the bits, so `0x181A` and the 128-bit alias of it are two spellings of one UUID and
/// the design may write either. What is refused is a value no phone can match — a name, a truncated
/// group, a byte in the wrong place.
fn is_ble_uuid(text: &str) -> bool {
    let text = text.trim();
    // A short UUID: `0x` and one to eight hex digits, which the host expands into the Bluetooth base.
    if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        return (1..=8).contains(&hex.len()) && hex.bytes().all(|b| b.is_ascii_hexdigit());
    }
    // A 128-bit UUID: five groups of 8-4-4-4-12 hex digits.
    let groups: Vec<&str> = text.split('-').collect();
    groups.len() == 5
        && groups
            .iter()
            .zip([8usize, 4, 4, 4, 12])
            .all(|(group, len)| group.len() == len && group.bytes().all(|b| b.is_ascii_hexdigit()))
}
/// Rule 9 of [`validate`]: a BLE composition **states its wire contract**.
///
/// `transport: ble` says the product speaks Bluetooth; it does not say what it advertises, and the
/// UUIDs a phone must match are a product fact that lives in neither the design (unless stated here)
/// nor the `ble` component (which knows the mechanism, not this product's slots). So the service and
/// its characteristics are stated in the composition, and every characteristic names the messages it
/// carries — each one a message the design declares, because a phone handed a shape nobody declared is
/// a shape nobody can encode.
///
/// The three ways it can be wrong are separate sentences, because they are separate repairs: a BLE
/// transport with no contract (state one), a contract on a transport that is not BLE (the block is for
/// something the product does not do), and a contract with a broken field (fix that field).
fn validate_ble_contract(spec: &ApplicationSpec, problems: &mut Vec<String>) {
    let Some(net) = &spec.network else {
        return;
    };
    match (&net.ble, net.transport.as_deref() == Some("ble")) {
        (None, false) => {}
        (None, true) => problems.push(
            "the composition's `network.transport` is `ble` but it states no wire contract — a BLE \
             product *is* a service and the characteristics under it, and without them the UUIDs a \
             phone must match live in no design at all. State `network.ble.service` (a `uuid` and a \
             `name`) and at least one `characteristics` entry (`name`, `uuid`, `direction`, \
             `messages`), or drop the transport"
                .into(),
        ),
        (Some(_), false) => problems.push(format!(
            "the composition states a `ble` wire contract but its `network.transport` is `{}` — the \
             service and its characteristics are what a **BLE** composition advertises, so either the \
             transport is `ble` or the block is a contract for something the product does not do",
            net.transport.as_deref().unwrap_or("unstated")
        )),
        (Some(ble), true) => validate_ble_facet(spec, ble, problems),
    }
}

/// The inside of rule 9: the **service**, then each **characteristic** under it.
fn validate_ble_facet(spec: &ApplicationSpec, ble: &BleFacet, problems: &mut Vec<String>) {
    match &ble.service {
        None => problems.push(
            "the composition's `ble` contract states no `service` — every characteristic lives under \
             one GATT service, and its `uuid` is what a phone filters discovery by"
                .into(),
        ),
        Some(service) => {
            if service.uuid.trim().is_empty() {
                problems.push(
                    "the `ble.service` states no `uuid` — it is the one value a phone filters the \
                     discovery by, so the product cannot be found without it"
                        .into(),
                );
            } else if !is_ble_uuid(&service.uuid) {
                problems.push(format!(
                    "the `ble.service` uuid '{}' is not a Bluetooth UUID — a UUID is a 16-/32-bit \
                     value (`0x181A`) or a 128-bit one (`xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx`), \
                     and anything else is a value no phone matches",
                    service.uuid
                ));
            }
            if service.name.trim().is_empty() {
                problems.push(
                    "the `ble.service` states no `name` — the name is what a reviewer reads the \
                     contract by (`sen66-remote`), and a contract with no word for its service is \
                     one nobody can review"
                        .into(),
                );
            }
        }
    }
    if ble.characteristics.is_empty() {
        problems.push(
            "the `ble` contract states no `characteristics` — a service with nothing under it is a \
             service no phone can do anything with; name the slots the product publishes and accepts"
                .into(),
        );
    }
    // The messages a characteristic may carry are the ones the design declares — the same set check
    // 6 already holds every declaration to.
    let declared: BTreeSet<String> = spec
        .messages
        .iter()
        .map(|decl| message_type_name(&decl.id))
        .filter(|name| !name.is_empty())
        .collect();
    let mut seen_names: BTreeSet<&str> = BTreeSet::new();
    let mut seen_uuids: BTreeSet<String> = BTreeSet::new();
    for ch in &ble.characteristics {
        let name = ch.name.trim();
        if name.is_empty() {
            problems.push(
                "a `ble` characteristic states no `name` — the name is what the design, the fill and \
                 the phone's own client all refer to the slot by"
                    .into(),
            );
        } else if !seen_names.insert(name) {
            problems.push(format!(
                "the `ble` characteristic '{}' is named twice — a name is how the contract and the \
                 fill refer to a slot, so two slots cannot share one",
                name
            ));
        }
        if ch.uuid.trim().is_empty() {
            problems.push(format!(
                "the `ble` characteristic '{}' states no `uuid` — a phone addresses a characteristic \
                 by its UUID, so a slot without one is unreachable",
                name
            ));
        } else if !is_ble_uuid(&ch.uuid) {
            problems.push(format!(
                "the `ble` characteristic '{}' has the uuid '{}', which is not a Bluetooth UUID — a \
                 UUID is a 16-/32-bit value (`0x181A`) or a 128-bit one \
                 (`xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx`)",
                name, ch.uuid
            ));
        } else if !seen_uuids.insert(ch.uuid.trim().to_ascii_lowercase()) {
            problems.push(format!(
                "two `ble` characteristics share the uuid '{}' — a phone addresses one slot by it, \
                 so two slots under one UUID are one slot it cannot tell apart",
                ch.uuid.trim()
            ));
        }
        if ch.direction.is_none() {
            problems.push(format!(
                "the `ble` characteristic '{}' does not say which way its messages flow — \
                 `direction` is `write`/`read` (phone → device) or `notify`/`indicate` (device → \
                 phone), and a slot that does not say is one the fill has to guess at",
                name
            ));
        }
        if ch.messages.is_empty() {
            problems.push(format!(
                "the `ble` characteristic '{}' carries no messages — a characteristic is a wire slot \
                 for something the product sends or accepts, so name the messages it carries \
                 (`messages: [sample]`)",
                name
            ));
        }
        for message in &ch.messages {
            let normalised = message_type_name(message);
            if normalised.is_empty() {
                problems.push(format!(
                    "the `ble` characteristic '{}' names a message '{}' that is not a name — a \
                     message is named by the id the design declares it with (`sample`, \
                     `start_sensing`)",
                    name, message
                ));
            } else if !declared.contains(&normalised) {
                problems.push(format!(
                    "the `ble` characteristic '{}' names the message '{}', which the design does not \
                     declare — add it to `messages:` (a type or a set) or fix the name; a phone can \
                     only be handed a shape the design states",
                    name, message
                ));
            }
        }
    }
}

/// `skip_serializing_if` for a flag that is off: a `Unit` with no facet annotation writes no key, so
/// the JSON record stays exactly what it was before facets existed.
fn is_false(value: &bool) -> bool {
    !*value
}

fn finish(problems: Vec<String>) -> Result<(), Vec<String>> {
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems)
    }
}

/// `from -> to`, both non-empty.
///
/// `pub(crate)` for the same reason [`find_cycle`] is: the scaffold asks the same question of the same
/// edges — it walks them to decide which actors can be handed a ref and which have to resolve a peer by
/// name — and an edge it read differently from `validate` would be a constructor `main/` could not call.
pub(crate) fn parse_edge(edge: &str) -> Option<(&str, &str)> {
    let (from, to) = edge.split_once("->")?;
    let (from, to) = (from.trim(), to.trim());
    if from.is_empty() || to.is_empty() {
        None
    } else {
        Some((from, to))
    }
}

/// A cycle in the wiring, as the path that closes it — `None` when the graph is a DAG.
///
/// Depth-first with an on-stack set, which is all a graph this size needs: the point is to catch the
/// mistake, and the *path* is what makes the refusal readable.
///
/// `pub(crate)` because the two frameworks read a cycle differently: `validate` **refuses** one for
/// `ramen`, and the fill prompt **names** one for `actors` — where a cycle is legal and is exactly what
/// the name registry resolves (`idf_projects::composition_block`).
pub(crate) fn find_cycle(spec: &ApplicationSpec) -> Option<Vec<String>> {
    let mut edges: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for edge in &spec.wiring {
        if let Some((from, to)) = parse_edge(edge) {
            edges.entry(from).or_default().push(to);
        }
    }
    let mut done: BTreeSet<&str> = BTreeSet::new();
    for unit in &spec.units {
        let mut path: Vec<&str> = Vec::new();
        let mut on_stack: BTreeSet<&str> = BTreeSet::new();
        if let Some(cycle) = walk(&unit.id, &edges, &mut done, &mut path, &mut on_stack) {
            return Some(cycle.into_iter().map(str::to_string).collect());
        }
    }
    None
}

fn walk<'a>(
    node: &'a str,
    edges: &BTreeMap<&'a str, Vec<&'a str>>,
    done: &mut BTreeSet<&'a str>,
    path: &mut Vec<&'a str>,
    on_stack: &mut BTreeSet<&'a str>,
) -> Option<Vec<&'a str>> {
    if on_stack.contains(node) {
        let start = path.iter().position(|n| *n == node).unwrap_or(0);
        let mut cycle = path[start..].to_vec();
        cycle.push(node);
        return Some(cycle);
    }
    if done.contains(node) {
        return None;
    }
    on_stack.insert(node);
    path.push(node);
    for next in edges.get(node).into_iter().flatten() {
        if let Some(cycle) = walk(next, edges, done, path, on_stack) {
            return Some(cycle);
        }
    }
    path.pop();
    on_stack.remove(node);
    done.insert(node);
    None
}

/// One component a library already has, as the design sees it: its name, and what its own manifest
/// says it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryComponent {
    pub name: String,
    /// `None` for a component that states no kind — one written by hand, or by an older version of the
    /// tool. Stated as unknown rather than assumed, because the kind is exactly what a design has to
    /// know to decide whether it is a device driver or pure code.
    pub kind: Option<crate::build::idf_projects::ComponentKind>,
    /// The **capability paths** its own manifest states (`provides:`), in the order written — empty for
    /// a component that states none.
    ///
    /// This is what lets a design *find* the component it means: a brief that asks for
    /// `radio.bluetooth` can see that the library's `ble` is the thing that provides it, rather than
    /// inventing a `ble_stream` driver for a radio the silicon already has. A name alone cannot say
    /// that, and the kind alone says only *what shape* it is, not *what it does*.
    pub provides: Vec<String>,
}

/// A **component library**, as far as a design needs to know it.
///
/// The design states `"source": "existing"` or `"source": "stub"` about every component it names, and
/// that is a claim about this library — so a design asked for without it is a design inventing which
/// parts already exist. Two of its facts matter:
///
/// * the components it has, which is what makes `existing` true or false;
/// * what its author wrote down about how it is meant to be used (`SPIRE.md`), which is the
///   architecture the design has to respect rather than invent around.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryFacts {
    /// Where it is, for the person reading the request. Not a fact the design acts on.
    pub root: String,
    pub components: Vec<LibraryComponent>,
    pub hints: Option<String>,
}

/// The framework rule, as the **brief request** states it.
///
/// `Some(chosen)` is the pinned case (the caller already decided); `None` is the derived one — which is
/// what the brief asks for, because the person confirms the choice at the board step. A composition
/// states its framework outright, so this rule is only ever spoken to the brief.
fn framework_rule(framework: Option<ApplicationFramework>) -> String {
    match framework {
        Some(chosen) => format!(
            "The framework is **{}** — the user chose it, so it is not yours to reconsider. Design \
             the composition for it.",
            chosen.as_str()
        ),
        None => "**Choose the framework** and justify it in one line. The rule:\n\
                 \n\
                 * **human timescale, interactive, command/event-driven -> `actors`** — a touch screen, a\n\
                 menu, a reading that updates once a second, a device reacting to commands and timers\n\
                 while holding state;\n\
                 * **machine timescale, high-rate data flowing through stages -> `ramen`** — video\n\
                 frames, kHz samples, an inference pipeline, where a value is *moved and transformed*\n\
                 rather than *waited on*.\n\
                 \n\
                 A *stream* is a component's job either way (a status channel and a sensor bus are both\n\
                 drivers): what decides the framework is whether the application **reacts** to the data\n\
                 or **pumps** it through stages."
            .to_string(),
    }
}

/// How many times a leg will ask the model before giving up.
///
/// Three, like the AppSpec requirements pass: enough for a model to fix a real mistake it made (a
/// forgotten field, a wiring edge that names nothing), and few enough that a model which *cannot*
/// produce an answer is reported rather than asked forever. Shared by the brief leg and the AppSpec
/// requirements pass so the two cannot drift.
pub const MAX_DESIGN_ATTEMPTS: usize = 3;

/// The repair turn: the same request, the answer that came back, and what is wrong with it.
///
/// Deliberately a whole new message rather than a conversation: the brief keeps no chat state,
/// so a prompt that carries the answer it is asking to fix is self-contained — which is what makes it
/// reproducible, testable, and independent of whatever the LLM service remembers.
fn repair_request(request: &str, previous: &str, problems: &[String]) -> String {
    let problems = problems
        .iter()
        .map(|p| format!("- {p}"))
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "{request}\n\n---\n\nYour previous answer was rejected by the checks. Fix it and return the \
         corrected JSON object, and nothing else.\n\n## What you answered\n\n{previous}\n\n## What is \
         wrong with it\n\n{problems}\n"
    )
}

/// The **six points** every description is read against — the fixed shape of a brief's `points`.
///
/// One entry per point: the `id` a `points` entry carries, and the question the request asks about it.
/// Named here, rendered into [`brief_request`] and checked by [`validate_brief`], so the six questions
/// the model is asked, the six entries a brief carries and the six rows a person sees are the same six —
/// the prompt, the check and the screen cannot drift apart.
///
/// It replaces the old `BRIEF_GAP_CEILING`, and the difference is the whole change. That constant capped
/// a **count** — how many questions a brief may ask — and a cap leaves the count the model's judgement
/// about how much a description left open, which live runs measured at 0, 1, 3, 6 and 10 questions for
/// one unchanged text. Six points remove the judgement instead of bounding it: every description is read
/// against all six, so what is *open* is no longer a number the model picks — it is which of the six
/// `decided` cells are filled.
pub const BRIEF_POINTS: [BriefPointSpec; 6] = [
    BriefPointSpec {
        id: "purpose",
        question: "what it does, in a paragraph",
    },
    BriefPointSpec {
        id: "senses",
        question: "what it **senses** (sensors, buttons, network, time — and roughly how fast)",
    },
    BriefPointSpec {
        id: "acts_on",
        question: "what it **acts on** (display, audio, motor, actuator, network)",
    },
    BriefPointSpec {
        id: "reacts_to",
        question: "what it **reacts to over time** (periodic? on-command? on-threshold? on-event?)",
    },
    BriefPointSpec {
        id: "timing",
        question:
            "**timing** — what is parallel, what is a human-rate UI, what is a machine-rate stream",
    },
    BriefPointSpec {
        id: "missing",
        question:
            "what happens **when something is missing** (a sensor absent, WiFi down, battery low)",
    },
];

/// One of [`BRIEF_POINTS`]: the `id` a `points` entry carries, and the question the request asks about
/// it. A struct rather than two parallel arrays, so an id and its question are read — and edited —
/// together.
pub struct BriefPointSpec {
    pub id: &'static str,
    pub question: &'static str,
}

/// Whether `id` is one of the six points — the check that makes an invented id (`purpose2`) a
/// misspelling to correct rather than an eighth point.
pub fn is_known_point(id: &str) -> bool {
    BRIEF_POINTS.iter().any(|point| point.id == id)
}

/// The **ceiling on `forks`**: the genuine either/or decisions a brief may hand back unanswered.
///
/// The successor to `BRIEF_GAP_CEILING`, and small on purpose. A fork is the one place a question
/// survives in a brief, and it survives only where the answer would change which capability or unit the
/// application is given **and** the description cannot settle it — so a brief handing back five has not
/// read the text, it has interviewed the person. Two is enough for the forks that are real (log to an SD
/// card or stream it over WiFi) and tight enough that the model must *decide* the rest and show the
/// decision in `decided`, which is a reading a person can correct by picking rather than by rewriting.
pub const BRIEF_FORK_CEILING: usize = 2;

/// The **design brief** — what a description says the application has to do, before a board is chosen
/// or any of it is decomposed.
///
/// This is the first step of the description-first flow, and it stops deliberately short of the
/// [application spec](ApplicationSpec). It reads a description into six things and no more:
///
/// * a `summary` — the application in a paragraph, for the person to confirm;
/// * a `framework` — derived from the description, and
///   confirmed by the person when they choose a board;
/// * `requires` — the **capabilities** the application needs, as paths the vocabulary knows
///   (`sensing.temperature`, `media.display`). Board-agnostic on purpose: this is what the application
///   has to do, never what a particular board happens to carry, which is the board step's question;
/// * `suggests` — the units the description implies, as bare names for the actor step to start from,
///   naming what it senses **and** what it acts on (a display and a touch screen are units);
/// * `points` — the description read against **each of the six questions** ([`BRIEF_POINTS`]): what the
///   description **said** about the point, and what was **decided** where it said nothing;
/// * `contracts` — the **shape of a message** the brief decided: its name and the fields that cross the
///   edge ([`BriefContract`]), stated in the same schema a `messages:` declaration uses so the compose
///   leg can carry it rather than ask for it again;
///
/// It also carries `forks`: the rare either/or decision the description cannot settle *and* the brief
/// will not settle alone, because the answer changes which capabilities or units the application is
/// given. A fork is a pick between named alternatives ([`BriefFork`]) that carry what they add, never an
/// open question — **the model drafts and the person edits, so the brief never asks the person to
/// enumerate what is missing.**
///
/// What the brief never does is name a board, a resource, a driver, a wiring edge or a *unit's* kind.
/// Those are steps two and three's to decide, and a brief that guessed them would be a decomposition
/// nobody asked for — the exact collision the brief exists to avoid. `contracts` is the one exception,
/// and it is not one in spirit: a message's **shape** is a decision the brief already made in prose
/// ("the shape of a message" is named among the proposals its prompt asks for), and stating it
/// structurally is what stops the fill from making the same decision a third time from memory. A
/// contract names no mailbox, no edge and no unit — it says what one message *is*, never who sends it.
///
/// The brief is a **guide, not a gate**. Its `requires` produces badges, a board-fit readout and soft
/// warnings; a capability nothing in the composition covers is reported, not refused, because the
/// person is mid-design and the rule the core enforces is the *spec's*, not the brief's. What is checked
/// here is what a later stage cannot recover from: each `requires` path is a capability the vocabulary
/// knows, and each contract is a message **name** with **field names** — an unknown path or a field that
/// is not an identifier is a misspelling rather than a new thing, exactly as a device's `roles` and a
/// resource's `roles` are checked.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesignBrief {
    /// The application in a paragraph, in the model's words, for the person to confirm.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub summary: String,
    /// The framework the description points at. Derived rather than pinned — the person confirms it at
    /// the board step, which is where it stops being a suggestion. `None` when the description is too
    /// thin to tell, which is an answer rather than a gap.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub framework: Option<ApplicationFramework>,
    /// The **capabilities** the application needs, as paths the vocabulary knows. Board-agnostic:
    /// `sensing.particulate` is what the application must do, not a claim that any board carries it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requires: Vec<String>,
    /// The **units** the description implies, as advisory lower_snake names (`sampler`,
    /// `air_quality`). **One per thing the application senses and one per thing it acts on** — a display
    /// (`view`) and a touch screen (`touch`) are units, not one — because a suggestion that named only
    /// the sensing side would leave half the application undesigned. Names only — no kind, no message,
    /// no wiring — because the composition is not designed yet and a suggestion is not a decision.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub suggests: Vec<String>,
    /// The description **read against each of the six points** ([`BRIEF_POINTS`]), one entry per point,
    /// each naming the point it answers. This is what replaced `gaps`.
    ///
    /// A `gaps` entry was a question the person had to answer by rewriting their description — coding in
    /// English — which is both the slowest way to answer a question and the only one the old brief
    /// offered. A reading is the opposite shape: the model answers the point, names the sentence it
    /// answered from in `said`, and where it had to supply the answer itself it says what it supplied in
    /// `decided`. Nothing here is a count, so nothing here can be counted differently twice.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub points: Vec<BriefPointRead>,
    /// The **message contracts** the brief decided: the shape of a message, stated as the fields that
    /// cross the edge ([`BriefContract`]).
    ///
    /// This is the one **structure** a brief holds, and it is here because the alternative is worse. The
    /// shape of a message is decided at brief time, in the `decided` prose of the `senses` and `acts_on`
    /// points; the decomposition keeps only its *name*; and the fill then re-decides the shape by hand
    /// inside the stub the scaffold wrote. Three statements of one decision, two of them from memory.
    /// A contract states it once, in the same schema a declaration uses, so the compose leg can carry it
    /// into `messages:` instead of asking for it again (`docs/composition-stages.md`).
    ///
    /// It is **not** a decomposition: a contract names no unit, no resource, no board and no edge, and
    /// says nothing about how many messages an inbox takes — a *set* is the decomposition's question. A
    /// contract for a message the composition never uses is not carried at all (see
    /// [`promote_contracts`]), because a declaration nothing names is refused by [`validate`].
    ///
    /// Empty is the ordinary answer: a brief that decided no message's shape leaves the type to the
    /// fill, exactly as one that decided nothing else leaves its point to the person.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub contracts: Vec<BriefContract>,
    /// The decisions the description cannot settle and the brief will not settle alone — **at most
    /// [`BRIEF_FORK_CEILING`]**, each a pick between named alternatives that carry the `requires` and
    /// `suggests` they would add.
    ///
    /// Empty is the ordinary answer. A fork exists only where a guess would change what the application
    /// *needs* (log to an SD card or stream it over WiFi), where the person's answer is one click and the
    /// model's guess would be a capability they did not ask for.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub forks: Vec<BriefFork>,
}

/// One point of a brief's reading: **what the description said** about it, and **what was decided** where
/// it said nothing.
///
/// This is a brief's `points` entry and the replacement for a `gaps` line. It is deliberately two cells
/// rather than one: `said` is the model's *reading* of the person's words — the part a person can check
/// against their own text — and `decided` is the model's *draft*, the answer it supplied so that the
/// design could carry on. A brief full of `said` and empty `decided` is a description that said
/// everything; a brief of empty `said` and full `decided` is a thin description the model carried by
/// guessing, and both read the same way on screen because both are prose attached to the point they
/// answer rather than a number attached to the whole.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BriefPointRead {
    /// Which of [`BRIEF_POINTS`] this is — one of the six ids, spelled exactly. Checked against the
    /// constant, so an invented id is a misspelling to correct rather than an eighth point.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub point: String,
    /// What the description says about the point, in the model's words. Empty when it says nothing —
    /// which is visible on screen as a blank reading and is the honest answer.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub said: String,
    /// What was **decided** for the point where the description says nothing: the answer the model
    /// supplied, including the proposals a brief was already allowed to make (a screen's look, a
    /// message's shape). Empty exactly when the description answered the point.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub decided: String,
}

/// One **message contract** a brief decides: the shape of a message, as the fields that cross the edge.
///
/// The fields are [`MessageField`]s rather than a parallel type, and that is the whole point: the brief
/// and the composition state a field **identically** — `name`, an optional `type` carried verbatim, an
/// optional `description` — so carrying a contract into `messages:` is a move rather than a translation,
/// and the two cannot drift into two spellings of one field.
///
/// A contract is a **type**, never a set: `message` is the id an actor's `message` refers to it by, and
/// `fields` are the members of the `struct` the fill writes. A set is *how many* messages an inbox takes,
/// which is the decomposition's question; the brief decides what one message **is**.
///
/// Checked by [`validate_brief`] for the one thing a later stage cannot recover: `message` is a name (the
/// same rule a declaration's `id` is held to), each field's `name` is a bare identifier, and each is
/// stated once. The `type` is a hint here exactly as it is there — a schema that policed C++ types would
/// invent a type system rather than carry a decision.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BriefContract {
    /// The message this contract is about — the id an actor's `message` names it by, and the name of the
    /// C++ type the fill writes (`Reading`, `Gesture`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub message: String,
    /// One line a reviewer reads: what this message carries, and what an actor does with it. It leads the
    /// generated type's doc comment, exactly as a declaration's `description` does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The fields the message carries, in the order they cross the edge — each a name, a type, and the
    /// line a person reads above the member.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<MessageField>,
}

/// A decision the brief could not settle from the description **and** could not settle alone: the answer
/// would change which capabilities or units the application is given.
///
/// This is the only question left in a brief, and it is a *pick* rather than a prompt. Each choice
/// carries the `requires` and `suggests` it would add, so answering a fork is choosing the capabilities —
/// the person edits the structure, and no wording reaches the model that could read three gaps where
/// they meant one.
///
/// Capped by [`BRIEF_FORK_CEILING`] and checked by [`validate_brief`]: a fork needs a known point, a
/// question, at least two choices, and choices that actually differ in what they bring.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BriefFork {
    /// Which of [`BRIEF_POINTS`] the decision belongs to — one of the six ids.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub point: String,
    /// The decision as the **choice** it is ("log to a card, or stream it over WiFi?"), because a fork
    /// the person cannot answer by picking is not a fork but a question in disguise.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub question: String,
    /// The named alternatives — at least two, and at least two of them differing in `requires` or
    /// `suggests`, because a choice whose answers bring the same thing decides nothing.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<BriefChoice>,
}

/// One answer to a [`BriefFork`]: a short name for the alternative and **what it would add** — the
/// capability paths and unit names true of this answer and not of the others.
///
/// The paths are what make a fork answerable in one click instead of in prose, so they are checked
/// against the vocabulary exactly as a brief's own `requires` are: a path nobody knows is a misspelling
/// here too.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BriefChoice {
    /// The alternative, in a word or three, for a button.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
    /// The **capabilities** this answer needs, as paths the vocabulary knows.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requires: Vec<String>,
    /// The **units** this answer implies, as advisory lower_snake names.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub suggests: Vec<String>,
}

/// The **brief request**: what the model is asked to read out of a description, before a board exists.
///
/// No board and no library are named, and that is the point: the brief is about what the application
/// *has to do*, and a brief written against a board would smuggle the board step's decision onto the
/// first screen. The six questions are in the prompt for the same reason they are in the design
/// request — a thin description should be reported as thin, question by question, rather than filled
/// with an invented device, address or protocol.
///
/// It also **reads the description against the six points** ([`BRIEF_POINTS`]) and tells the model what
/// to do with each: answer it, showing both the sentence it answered from and the decision it supplied
/// where there is none. That is the change from the brief that asked — a *reporting* brief handed the
/// person a variable number of questions, and live runs measured one unchanged description at 0, 1, 3, 6
/// and 10 of them, because "how much did this leave open" is a judgement and not a fact a request can pin
/// down. Six fixed points take the judgement out: the model reads all six every time, and what is open
/// falls out of which `decided` cells it filled rather than out of how many questions it thought of.
///
/// `forks` is the one place a question survives, and it is stated as a **ceiling the model can count** —
/// [`BRIEF_FORK_CEILING`], and only for a decision that would change what the application is given — so
/// the prompt, [`validate_brief`]'s check and the person's screen all read from the same constant.
///
/// It also asks for **`contracts`**: the shape of a message the brief decided, in the same field schema a
/// `messages:` declaration uses ([`BriefContract`]). That is the one structure a brief holds, and it is
/// asked for beside the `decided` cell it belongs to — the shape was already being decided in prose
/// there, so the request only says where it goes.
pub fn brief_request(description: &str) -> String {
    format!(
        r#"You are reading the **description** of an ESP-IDF application, before a board is chosen
and before any decomposition is designed. The output is a JSON **design brief** that a person reviews
and the board and actor steps are built from.

## What the application has to do

{description}

**Read it against these six points and answer every one — a brief is a reading, not an interview:**

{points}

Each of the six gets one entry in `points`, and each entry has two cells:

* `said` — **what the description says about the point**, in your words. `""` when it says nothing about
  it;
* `decided` — **what you decided for the point** where the description left it open. Decide it yourself:
  the rest of the design is built on this reading, so a decision you can defend is worth more to the
  person than a question they have to answer. Your own proposals belong here too — the look of a screen,
  the shape of a message, the numbers a display shows — so the person reviews a concrete decision rather
  than being asked for one. `decided` is `""` exactly when the description answered the point. When the
  thing you decided is **what a message carries**, state it in `contracts` as well: that shape is the one
  part of a reading that otherwise gets re-decided in code.

**Never hand the person a question to answer in their own words.** A question here means they edit their
description, you read it again, and the answer may differ the next time — the slowest loop there is, and
the one that made this brief ask 0, then 1, then 6 things about the same text. You draft; they edit your
draft. So **decide the point**, and let the person see the decision and correct it if it is wrong.

`forks` is the one exception, and it is a **pick, not a question**: use it only where a decision would
change which capabilities or units the application is given (log to an SD card, or stream it over WiFi)
and the description does not settle it. Each fork has a `question` and at least two named `choices`, and
each choice carries the `requires` and `suggests` it would add — so answering it is choosing the
capabilities in one click. **At most {fork_ceiling}.** If you cannot name the alternatives it is not a
fork: decide it and put the decision in `decided`. Two questions about one point are one fork, and a
point the description already answers is never a fork at all.

A **fork is a requirement decision, never a hardware one.** A hardware fact is never something to ask
for: never ask the person for an I²C address, a pin number, a bus or a protocol — not in `forks`, and
not in `decided` either. A device is **named rather than addressed**: how it is wired and at what
address is resolved from the board and the device-facts store at the board and resource steps, so an
address is a **hardware fact** this step cannot act on. Where the description leaves a hardware fact
open, decide it the way you decide everything else — pick the obvious answer and say so in `decided`.

A **fork is a decision about behaviour, never about appearance.** The one thing you decide *for* the
person about a display is its **function** — how many screens, what each must **show** (which readings or
values) — and what the user can **do** and what it causes; decide those and put them in `decided` or
`summary`. How the UI *looks* is **yours to propose**, never a question for the person: an icon, a
colour, a font, a spacing, a layout, an animation — "how it looks" — belongs in your own words, so the
person reviews a concrete look instead of answering for one. Appearance is **never a fork**, and it is not
a `decided` the person has to supply either — propose it.

## The framework

{framework_rule}

## The capability vocabulary

A `requires` path must be one of these, spelled exactly as written — never a paraphrase, and never a
name that is not on the list (an SD card is `storage.sd`, a real-time clock is `timekeeping.rtc`):

{vocabulary}

## The brief

```json
{{
  "summary": "what this application does, in one paragraph",
  "framework": "actors" | "ramen",
  "requires": ["sensing.temperature", "media.display"],
  "suggests": ["sampler", "air_quality", "view", "touch"],
  "points": [
    {{ "point": "purpose",   "said": "what the description says about it", "decided": "what you decided where it says nothing, or empty" }},
    {{ "point": "senses",    "said": "…", "decided": "…" }},
    {{ "point": "acts_on",   "said": "…", "decided": "…" }},
    {{ "point": "reacts_to", "said": "…", "decided": "…" }},
    {{ "point": "timing",    "said": "…", "decided": "…" }},
    {{ "point": "missing",   "said": "…", "decided": "…" }}
  ],
  "contracts": [
    {{ "message": "Reading", "description": "what this message carries, in one line",
       "fields": [
         {{ "name": "pm_2_5", "type": "uint16", "description": "what the field carries" }},
         {{ "name": "pm_10",  "type": "uint16", "description": "…" }}
       ] }}
  ],
  "forks": [
    {{ "point": "acts_on",
       "question": "the decision you cannot settle, phrased as the choice it is",
       "choices": [
         {{ "label": "a short name for one answer", "requires": ["capability.path"], "suggests": ["unit"] }},
         {{ "label": "the other answer", "requires": ["other.path"], "suggests": ["other_unit"] }}
       ] }}
  ]
}}
```

* `summary` — the application in a paragraph, in your words, for the person to confirm;
* `framework` — the choice from the rule above, derived from the description; the person confirms or
  overrides it when they choose a board;
* `requires` — the **capabilities** the application needs, as paths chosen **exactly** from the
  vocabulary below. Board-agnostic: what the application has to do, never what any particular board
  carries — which board satisfies it is the next step's question;
* `suggests` — the **units** the description implies, as plain lower_snake names (`sampler`,
  `air_quality`), for the actor step to start from. Suggest **one name for each thing the application
  senses and each thing it acts on**: a display is a unit (`view`), a touch screen is a unit (`touch`),
  a speaker is a unit (`audio`) — naming only what it senses leaves half the application undesigned.
  Names only: no kind, no message and no wiring, because the composition is not designed yet;
* `points` — **one entry for each of the six points above, and all six of them**, each
  `{{ "point": "<id>", "said": "…", "decided": "…" }}`. The ids are `purpose`, `senses`, `acts_on`,
  `reacts_to`, `timing` and `missing`, each **exactly once**. `said` is what the description says about
  the point — empty when it says nothing, which is the honest answer and not a failure. `decided` is
  what you decided where it says nothing, empty when the description answered it. A point whose `said`
  is empty is a point the description left open, and the decision you put in `decided` is what carries
  the design forward;
* `contracts` — the **shape of a message** you decided, each `{{ "message": "<a message name>", … }}`. The
  fields are what cross the edge: `{{ "name": "pm_2_5", "type": "uint16", "description": "…" }}`. The
  `type` is a **hint** carried verbatim into the code (`uint16`, `float`, `enum(tap, long_press)`), so
  write the type the thing at the other end really speaks; `name` is a bare identifier and the one part
  checked. A contract is a **type, never a mailbox**: it names no unit, no edge and no board, and says
  nothing about how many messages an inbox takes. State one only where a `decided` cell decided what a
  message *carries* — that decision is otherwise made again, by hand, in the fill. Empty is the ordinary
  answer;
* `forks` — **at most {fork_ceiling}**, and only for a decision that would change which capabilities or
  units the application is given. Each is `{{ "point": "<id>", "question": "…", "choices": [ … ] }}` with
  **at least two choices**, each `{{ "label": "…", "requires": […], "suggests": […] }}`, and at least two
  of the choices must differ in what they bring — a choice whose answers add the same thing decides
  nothing. Every `requires` path inside a choice is checked against the vocabulary exactly as the brief's
  own are, so a path a choice names must be on the list too.

Nothing in a brief is a question the person answers in prose: a **fork is a decision about behaviour**
(points 1–6), and where behaviour is unclear you **decide** it. A **hardware fact** is never a fork,
because **a device is named rather than addressed** — an address, a pin, a bus or a protocol is resolved
from the board and the device-facts store later, not asked here. And an **appearance** fact — an icon, a
colour, a font, a layout — is never a fork either: the look is yours to propose, not the person's to
specify.

Do **not** name a board, a resource, a driver component or a wiring edge: none of those is decided here.

Respond with **only the JSON object**, and nothing else."#,
        fork_ceiling = BRIEF_FORK_CEILING,
        description = description.trim(),
        points = brief_points_for_prompt(),
        framework_rule = framework_rule(None),
        vocabulary = vocabulary_for_prompt(),
    )
}

/// The six points rendered for the brief prompt: the numbered list a description is read against, built
/// from [`BRIEF_POINTS`] so the questions the model is asked and the ids its `points` must carry are the
/// same six. Each line leads with the **id**, because the id is what an answer is keyed by — the one on
/// the screen, the one [`validate_brief`] checks, and the one a person's edit is recorded against.
fn brief_points_for_prompt() -> String {
    BRIEF_POINTS
        .iter()
        .enumerate()
        .map(|(index, point)| format!("{}. `{}` — {}", index + 1, point.id, point.question))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The capability vocabulary, rendered for the brief prompt: every known path grouped by its
/// category, so the model picks an exact name (`storage.sd`, `timekeeping.rtc`) instead of
/// paraphrasing one (`storage.sdcard`, `time.rtc`).
fn vocabulary_for_prompt() -> String {
    crate::capability_vocabulary::categorized_paths()
        .into_iter()
        .map(|(category, paths)| format!("- {category}: {}", paths.join(", ")))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Read a brief out of the model's answer — the same fence-forgiving JSON reader the spec uses, for the
/// same reason: a fence is a formatting habit rather than a different answer.
pub fn parse_brief(text: &str) -> Result<DesignBrief, String> {
    let trimmed = text.trim();
    let body = trimmed
        .strip_prefix("```json")
        .or_else(|| trimmed.strip_prefix("```"))
        .map(|rest| rest.trim_end_matches("```").trim())
        .unwrap_or(trimmed);
    serde_json::from_str(body).map_err(|e| {
        format!(
            "the design brief did not parse: {e}. It is JSON of the form {{summary, framework, \
             requires, suggests, points, contracts, forks}} — see the brief request for the exact \
             fields."
        )
    })
}

/// The rules a brief is held to: every `requires` path — the brief's own and the ones its forks offer —
/// is a capability the **vocabulary** knows; every `points` entry names one of the six points
/// ([`BRIEF_POINTS`]) and names it once; every `contracts` entry names a message and gives it fields that
/// are field names, each stated once; and `forks` keeps to its ceiling ([`BRIEF_FORK_CEILING`]) with
/// choices that actually differ.
///
/// Returns every problem rather than the first, exactly as [`validate`] does, so a repair round can fix
/// as much as it can in one turn. The rest of a brief is prose — a `summary`, a `said`, a `decided`, a
/// name — and **prose is not checked**: the brief guides a person, it does not gate them. A contract is
/// the exception because it is not prose: it becomes a `struct` in the generated code, so its names are
/// the compiler's to read and are checked here, where the model can still be told.
///
/// What *is* checked is what a person **cannot see from the screen**. A misspelled capability reads as a
/// capability. An entry pointing at `purpose2` reads as a reading that simply never appeared beside the
/// point it belongs to. Two entries for `timing` read as one point with two answers and no way to tell
/// which the design used. A fork offering the same capabilities twice reads as a choice where there is
/// none. Each is a mistake to correct rather than a reading to show.
///
/// What is deliberately **not** checked is a point the model left out. Under the old `gaps` a missing
/// question was invisible — the count moved and nothing on screen said which reading was short — which is
/// why the count itself had to be checked. A missing point is now a **blank row among six labelled
/// ones**: the label is on the screen, the reading is not, and the person sees exactly which question
/// went unread. A check a person can perform by looking is not the code's to perform, and failing a brief
/// over a visible gap would turn a reading into a dead step.
pub fn validate_brief(brief: &DesignBrief) -> Result<(), Vec<String>> {
    let mut problems: Vec<String> = Vec::new();

    // The brief's own capabilities and the ones its forks offer: the same check, because an unknown path
    // is a misspelling wherever it is written.
    for path in brief.requires.iter().chain(
        brief
            .forks
            .iter()
            .flat_map(|fork| &fork.choices)
            .flat_map(|choice| &choice.requires),
    ) {
        if !crate::capability_vocabulary::is_known_path(path) {
            problems.push(format!(
                "'{path}' is not a capability the vocabulary knows — a `requires` entry is a \
                 capability path like `sensing.particulate` or `media.display`, and a name nobody \
                 named is a misspelling rather than a new capability"
            ));
        }
    }

    // **The six points, once each.** An id nobody knows is a seventh point no row on screen can show,
    // and a repeated id is two readings of one point with nothing to say which the design used.
    let mut seen: Vec<&str> = Vec::new();
    for read in &brief.points {
        if !is_known_point(&read.point) {
            problems.push(format!(
                "`points` names '{}', which is not one of the six points — the ids are {}",
                read.point,
                point_ids()
            ));
        } else if seen.contains(&read.point.as_str()) {
            problems.push(format!(
                "`points` reads '{}' twice — the six points are one entry each, and two entries about \
                 one point are one point asked twice",
                read.point
            ));
        } else {
            seen.push(&read.point);
        }
        // A listed point with nothing in either cell is a point claimed and not read: the row would be
        // blank under a label that promises a reading.
        if read.said.trim().is_empty() && read.decided.trim().is_empty() {
            problems.push(format!(
                "`points` lists '{}' with nothing in `said` or `decided` — a point is read by saying \
                 what the description says about it (`said`) or by deciding it (`decided`), and an \
                 entry with neither has read nothing",
                read.point
            ));
        }
    }

    // **The message contracts.** A contract is the one *structure* a brief holds, so it is the one part of
    // a brief a later stage must not have to re-decide — which means it has to be legible to that stage:
    // a message **name**, and fields that are field names, because those fields become the members of the
    // `struct` the fill writes (`validate`'s own rule, applied one stage earlier so the model is told in
    // the turn that wrote it rather than in the compose turn that carries it).
    let mut contracted: BTreeSet<String> = BTreeSet::new();
    for (index, contract) in brief.contracts.iter().enumerate() {
        let position = index + 1;
        let message = message_type_name(contract.message.trim());
        if message.is_empty() {
            problems.push(format!(
                "contract {position} names no message — a contract is `{{ \"message\": \"Reading\", \
                 \"fields\": [ … ] }}`, and the message is the id an actor's `message` refers to it by \
                 (`Reading`, `reading`)"
            ));
            continue;
        }
        if !contracted.insert(message.clone()) {
            problems.push(format!(
                "contract {position} states the message '{}' twice — a message has one shape, and two \
                 contracts for one message are two answers with nothing to say which the design used",
                contract.message
            ));
        }
        // A contract with no fields decides no *shape* — a name with nothing under it is a **declared
        // stub**, which is what the decomposition already states by naming the message at all. Refused
        // rather than carried, because an empty declaration in the brief reads as a decision that was
        // made and would arrive in `messages:` looking like one.
        if contract.fields.is_empty() {
            problems.push(format!(
                "contract {position} ('{}') states no `fields` — a contract is the *shape* of a message, \
                 and a message whose shape is not decided is a name the decomposition states on its own",
                contract.message
            ));
        }
        let mut members: BTreeSet<String> = BTreeSet::new();
        for field in &contract.fields {
            let name = field.name.trim();
            if !is_field_name(name) {
                problems.push(format!(
                    "contract {position} ('{}') has a field '{}' that is not a name — a field is a member \
                     of the generated `struct`, so it is a bare identifier (`pm_2_5`)",
                    contract.message, field.name
                ));
                continue;
            }
            if !members.insert(name.to_string()) {
                problems.push(format!(
                    "contract {position} ('{}') states the field '{}' twice — `fields` is a list of \
                     distinct members, and two that mean one name are one field written twice",
                    contract.message, field.name
                ));
            }
        }
    }

    // **The forks.** The ceiling is stated in the request from this same constant, and the rest is what
    // makes a fork answerable in one click: two alternatives that bring different things.
    if brief.forks.len() > BRIEF_FORK_CEILING {
        problems.push(format!(
            "`forks` has {} entries, but a fork is kept for a decision that changes what the \
             application is given: keep at most {BRIEF_FORK_CEILING} and decide the rest yourself, \
             stating each decision in `decided`",
            brief.forks.len()
        ));
    }
    for (index, fork) in brief.forks.iter().enumerate() {
        let position = index + 1;
        if !is_known_point(&fork.point) {
            problems.push(format!(
                "fork {position} names '{}', which is not one of the six points — the ids are {}",
                fork.point,
                point_ids()
            ));
        }
        if fork.question.trim().is_empty() {
            problems.push(format!(
                "fork {position} has no `question` — the decision, phrased as the choice it is"
            ));
        }
        if fork.choices.len() < 2 {
            problems.push(format!(
                "fork {position} offers {} choice(s) — a fork is a pick between at least two named \
                 alternatives, and one answer is not a choice",
                fork.choices.len()
            ));
        }
        if fork
            .choices
            .iter()
            .any(|choice| choice.label.trim().is_empty())
        {
            problems.push(format!(
                "fork {position} has a choice with no `label` — each alternative needs the short name \
                 its button carries"
            ));
        }
        // Two choices that bring the same capabilities and units are one answer written twice: the person
        // would be picking between identical outcomes, and nothing about the application would change.
        let distinct = fork
            .choices
            .iter()
            .map(|choice| (&choice.requires, &choice.suggests))
            .collect::<std::collections::BTreeSet<_>>()
            .len();
        if !fork.choices.is_empty() && distinct < 2 {
            problems.push(format!(
                "fork {position} offers choices that bring the same capabilities and units — a fork \
                 exists because the answer changes what the application is given, and identical \
                 answers change nothing"
            ));
        }
    }

    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems)
    }
}

/// The six point ids, rendered for a refusal — `purpose`, `senses`, … — so a repair turn can name the
/// vocabulary rather than say "not one of the six" and leave the model to guess which one it invented.
fn point_ids() -> String {
    BRIEF_POINTS
        .iter()
        .map(|point| format!("`{}`", point.id))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The **brief phase's LLM stage**: ask, parse, check `requires` against the vocabulary, and repair.
///
/// Shaped like the AppSpec requirements pass — the LLM is an injected async `call`, the repair turn is
/// a whole self-contained message, and the attempts are bounded — so the brief is tested on canned
/// answers with no live actor and no network, and a model that cannot produce one is reported rather
/// than asked forever.
pub async fn brief_application<F, Fut>(description: &str, call: F) -> Result<DesignBrief, String>
where
    F: Fn(String) -> Fut,
    Fut: std::future::Future<Output = Result<String, String>>,
{
    let request = brief_request(description);
    let mut prompt = request.clone();
    let mut last_problems: Vec<String> = Vec::new();

    for attempt in 1..=MAX_DESIGN_ATTEMPTS {
        let answer = call(prompt.clone()).await.map_err(|e| {
            format!(
                "the brief request was not answered (attempt {attempt} of {MAX_DESIGN_ATTEMPTS}): {e}"
            )
        })?;
        let problems = match parse_brief(&answer) {
            // A parse failure is a problem like any other, so a model that answered in prose gets told
            // so and asked again rather than failing the whole brief phase on a formatting habit.
            Err(parse_problem) => vec![parse_problem],
            Ok(brief) => match validate_brief(&brief) {
                Ok(()) => return Ok(brief),
                Err(problems) => problems,
            },
        };
        prompt = repair_request(&request, &answer, &problems);
        last_problems = problems;
    }

    Err(format!(
        "the brief phase produced no valid brief in {MAX_DESIGN_ATTEMPTS} attempts. The last \
         answer's problems were:\n  - {}",
        last_problems.join("\n  - ")
    ))
}

/// A brief, rendered for the compose prompt: what it read and decided, in the words the person
/// reviewed.
///
/// The compose leg is downstream of the brief, so it must not re-read the description and reach a
/// different conclusion — it starts from the reading the person already confirmed. `decided` is
/// carried verbatim and prominently, because it is the answer the brief supplied where the
/// description was silent: a composition that dropped it would silently re-decide a point a person
/// had seen.
fn brief_for_prompt(brief: &DesignBrief) -> String {
    let mut out = String::new();
    if !brief.summary.trim().is_empty() {
        out.push_str(&format!("Summary: {}\n\n", brief.summary.trim()));
    }
    if let Some(framework) = brief.framework {
        out.push_str(&format!("Framework (derived): {}\n\n", framework.as_str()));
    }
    if !brief.requires.is_empty() {
        out.push_str(&format!(
            "Capabilities it needs: {}\n\n",
            brief.requires.join(", ")
        ));
    }
    if !brief.suggests.is_empty() {
        out.push_str(&format!(
            "Units it implies: {}\n\n",
            brief.suggests.join(", ")
        ));
    }
    if !brief.points.is_empty() {
        out.push_str("Read against the six points:\n");
        for read in &brief.points {
            let said = match read.said.trim() {
                "" => "(nothing said)".to_string(),
                said => format!("\"{said}\""),
            };
            out.push_str(&format!("- `{}`: said {said}", read.point));
            if !read.decided.trim().is_empty() {
                out.push_str(&format!(" — decided: \"{}\"", read.decided.trim()));
            }
            out.push('\n');
        }
        out.push('\n');
    }
    if !brief.contracts.is_empty() {
        out.push_str(
            "Message contracts it decided (declare each one the composition uses in `messages:`, with \
             exactly these `fields` — a later stage refines a name, it does not re-decide it):\n",
        );
        for contract in &brief.contracts {
            let message = contract.message.trim();
            match contract
                .description
                .as_deref()
                .map(str::trim)
                .filter(|line| !line.is_empty())
            {
                Some(line) => out.push_str(&format!("- `{message}` — {line}\n")),
                None => out.push_str(&format!("- `{message}`\n")),
            }
            for field in &contract.fields {
                let name = field.name.trim();
                let kind = field
                    .r#type
                    .as_deref()
                    .map(str::trim)
                    .filter(|kind| !kind.is_empty());
                let about = field
                    .description
                    .as_deref()
                    .map(str::trim)
                    .filter(|line| !line.is_empty());
                match (kind, about) {
                    (Some(kind), Some(about)) => {
                        out.push_str(&format!("  - `{name}` ({kind}) — {about}\n"))
                    }
                    (Some(kind), None) => out.push_str(&format!("  - `{name}` ({kind})\n")),
                    (None, Some(about)) => out.push_str(&format!("  - `{name}` — {about}\n")),
                    (None, None) => out.push_str(&format!("  - `{name}`\n")),
                }
            }
        }
        out.push('\n');
    }
    out.trim_end().to_string()
}

/// One library component, as the compose prompt lists it: its name, the kind its own manifest states,
/// and the capability paths it `provides`.
///
/// The name alone was the old rendering, and it is why a design could see `ble` in the list and still
/// invent `ble_stream` beside it: a list of bare names says nothing about *what each one is* or *what
/// it does*. The kind says a driver from a library (which decides whether a component is also a
/// `resources` entry), and the `provides` says which capability the component is the answer to.
fn library_component_for_prompt(component: &LibraryComponent) -> String {
    let kind = match component.kind {
        Some(kind) => kind.as_str().to_string(),
        None => "kind unstated".to_string(),
    };
    if component.provides.is_empty() {
        format!("`{}` ({kind})", component.name)
    } else {
        let provides: Vec<String> = component
            .provides
            .iter()
            .map(|path| format!("`{path}`"))
            .collect();
        format!(
            "`{}` ({kind}, provides {})",
            component.name,
            provides.join(", ")
        )
    }
}

/// A component library, rendered for the compose prompt: what it has, and what its author wrote
/// about how it is meant to be used.
///
/// `source: existing` is a claim about this library, so a design asked for without it is a design
/// guessing which parts already exist. The `SPIRE.md` hints are the architecture the design has to
/// respect rather than invent around. Absent, the prompt says so and tells the model to mark every
/// component it writes as a stub — the honest answer, rather than a silent `existing`.
fn library_for_prompt(library: Option<&LibraryFacts>) -> String {
    let Some(library) = library else {
        return "None was read — mark every component this design writes as `source: \"stub\"`, and do \
                not name a component as `existing`."
            .to_string();
    };
    let mut out = if library.components.is_empty() {
        format!(
            "The library at `{}` has no components yet.",
            library.root.trim()
        )
    } else {
        let names: Vec<String> = library
            .components
            .iter()
            .map(library_component_for_prompt)
            .collect();
        format!(
            "The library at `{}` has these components: {}. A component on this list may be \
             `source: \"existing\"`; one that is not is a stub this project writes. A `driver` is \
             named **twice** (a component unit and the `resources` entry of that name, which states its \
             bus and address); a `library` is named **once** — a unit only, with no `bus` and no \
             `resources` entry — and is reached through the `uses` of the unit that calls it. When a \
             capability the brief asks for is one of a component's `provides`, that component is the \
             one to use: the on-chip radio (`radio.bluetooth`, `radio.wifi`) is provided by a library \
             component like `ble`, not by a driver on a bus.",
            library.root.trim(),
            names.join(", ")
        )
    };
    if let Some(hints) = library
        .hints
        .as_deref()
        .map(str::trim)
        .filter(|h| !h.is_empty())
    {
        out.push_str(&format!(
            "\n\nWhat its author wrote about how it is meant to be used (`SPIRE.md`):\n\n{hints}"
        ));
    }
    out
}

/// The **compose request**: the second leg of the description-first flow — a brief and a board read
/// into a composition.
///
/// The brief said *what the application has to do*; the board says *what it may reach*. This prompt
/// carries both, and it carries the board's **real facts** ([`BoardFacts::design_block`]) rather than
/// its name, because the failure this leg exists to stop is a design that invents a pin, an address
/// or a bus the board does not have — a fact the resolution would refuse a round later, and only
/// after the person had read the design.
///
/// The answer is the **same shape** a `composition.spire` parses ([`ApplicationSpec`]), so what the
/// model returns is a composition rather than a sketch of one, and the checks that follow are the
/// checks the file itself is held to.
///
/// The brief's **`contracts`** are carried in it as its decided message shapes, field by field, with the
/// rule that a later stage refines a name rather than re-deciding it — so the model declares what the
/// brief decided instead of inventing a second shape for the same message.
pub fn compose_request(
    brief: &DesignBrief,
    board: &BoardFacts,
    library: Option<&LibraryFacts>,
    name: &str,
) -> String {
    let name = match name.trim() {
        "" => "the application",
        name => name,
    };
    let framework_field = match brief.framework {
        Some(framework) => format!("\"{}\"", framework.as_str()),
        None => "\"actors\" | \"ramen\"".to_string(),
    };
    format!(
        r#"You are designing the **composition** of an ESP-IDF application called `{name}`. Its
description has already been read into a **brief**, and its board has been chosen. Read both into a
single validated composition, in JSON, of exactly the shape below.

## The brief — what the application has to do

{brief}

## The board it is built for

{board}

## The component library it is built against

{library}

## The framework

{framework_rule}

## The capability vocabulary

A resource's `roles` entry is a path on this list, spelled exactly — never a paraphrase:

{vocabulary}

## The composition

```json
{{
  "description": "the application in a paragraph, carried verbatim into the generated headers",
  "framework": {framework_field},
  "justification": "one line: why this framework",
  "board": {{ "board": "{board_id}", "chip": "{chip}", "bsp": "{bsp}", "hal": "" }},
  "resources": [
    {{ "name": "sps30", "roles": ["sensing.particulate"], "via": "library",
       "bus": "i2c_internal", "address": "0x69" }}
  ],
  "messages": [
    {{ "id": "Reading", "fields": [ {{ "name": "pm_2_5", "type": "uint16", "description": "…" }} ] }},
    {{ "id": "supervision", "kinds": ["Reading", "Command"] }}
  ],
  "units": [
    {{ "id": "sps30", "kind": "component", "role": "driver", "source": "existing",
       "bus": "i2c", "provides": "one line a reviewer reads" }},
    {{ "id": "air_quality", "kind": "actor", "message": "Reading",
       "uses": ["sps30", "rolling_average"], "sends_to": ["view"],
       "state": "the last reading", "description": "what this actor does" }},
    {{ "id": "view", "kind": "actor", "message": "Reading", "description": "what it shows" }}
  ],
  "wiring": ["air_quality -> view"]
}}
```

The rules the checks hold it to:

- `framework` matches the rule above. A composition states it outright, so it must be exactly
  `actors` or `ramen` — and it is the same framework for every unit.
- `board.board` is exactly `{board_id}`; `board.chip` and `board.bsp` are the board's own, copied
  from above and never invented.
- Every `resources[].roles` path is on the vocabulary. A device that is more than one capability
  (`sensing.temperature` and `sensing.humidity`) lists every one of them.
- A resource's `bus` is a **wiring function the board states above** (`i2c_internal`, `sd`,
  `grove.a`) — never a protocol name and never a pin. Its `address` is the part's own; leave it empty
  when the part has none.
- `via` is `board` for a part the board fits or realizes (it is still declared here, with its roles),
  `library` for a part driven by a component of this project, and `published` for a managed
  dependency. A component with `role: "driver"` is named **twice**: as a `component` unit and as the
  `resources` entry of that same name (`via: library` or `published`), which is the one place its
  bus and address are stated — a driver with no such resource is refused.
- A component with `role: "library"` (pure code, and every part of the on-chip radio stack) is named
  **once**: a `component` unit only. It states **no `bus`**, has **no `resources` entry**, and is
  reached through the `uses` of the unit that calls it. A library component that also had a
  `resources` entry would be a device invented for code that owns no device.
- Every unit's `uses` reaches a **declared resource** (a device) or a **declared unit** (a pure
  component). A device is held in **exactly one** unit's state — the owner — and every other unit
  that needs it messages the owner.
- Every unit's `kind` is the framework's: `actors` has `actor` and `component` units, `ramen` has
  `stage` and `component` units. Never a mixed application.
- Every `actor` states a `message`; every `stage` states a `pulls` or a `pushes` (a source has only
  `pushes`, a sink only `pulls`). A stage that `pulls` is called by whatever pushes into it, so it
  states no clock of its own.
- A **source** stage — the one the chain starts from — may state `every_ms`: the period, in
  milliseconds, that `main/`'s pump calls it at. State it where the product has a cadence a person
  would recognise (`120000` for a two-minute sample); leave it out where the stage is driven by what it
  reads (a camera delivering frames) and the chain runs as fast as it can. At most one stage states it:
  one chain is pumped by one loop.
- `wiring` states every edge as `"from -> to"` by unit id, and an actor's `sends_to` agrees with it.
- A `component` is **used, never wired**: it holds a device or an algorithm, and has no ports and no
  mailbox — so it states no `message`, no `state`, no `pulls`/`pushes`, no `sends_to` and no `uses`,
  `wiring` never names it, and nothing `sends_to` it. Wire the unit that *uses* it, and let that unit
  list the component's id in its `uses`.
- The component and the unit that uses it are **two units with two ids**: the id in `uses` is the
  component's, the id in `wiring` and `sends_to` is a unit's. Never give one id to both — every unit
  id is declared **once** across the whole composition, components and actors alike, because an id
  is what `uses`, `wiring` and `sends_to` are *by*.
- `source` is `existing` only for a component the library lists; otherwise `stub` (a component this
  project writes) or `published` (with its `registry` name). The library list above states each
  component's `kind` and what it `provides`: use the component whose `provides` matches the capability
  the brief asks for, and never invent a second component beside it. In particular the **on-chip
  radio** (`radio.wifi`, `radio.bluetooth`) is the chip's own, provided by a **library** component
  (the library's `ble` provides `radio.bluetooth`) — not a `driver` on a `bus`, and never a new
  device invented for it.
- The brief's **message contracts** are decisions, not suggestions. Where the composition uses one of
  those messages, declare it in `messages:` with the brief's `fields` — the same names, the same `type`s,
  in the brief's order, and its `description` carried into the declaration. Do not re-decide a field the
  brief already named, and do not declare a contract the composition never uses: a message nothing
  receives, carries or ports is refused as invented.
- Design only what the brief says the application does. Do not add a device, a unit or an edge the
  brief did not ask for — the composition **is** the application, not a superset of it.

Respond with **only the JSON object**, and nothing else."#,
        name = name,
        brief = brief_for_prompt(brief),
        board = board.design_block(),
        library = library_for_prompt(library),
        framework_rule = framework_rule(brief.framework),
        vocabulary = vocabulary_for_prompt(),
        framework_field = framework_field,
        board_id = board.id.trim(),
        chip = board.chip.trim(),
        bsp = board.bsp.trim(),
    )
}

/// The **compose phase's LLM stage**: brief + board → parse → check → repair, bounded by
/// [`MAX_DESIGN_ATTEMPTS`].
///
/// Shaped like [`brief_application`], for the same reasons: the LLM is an injected async `call`, the
/// repair turn is a whole self-contained message, and the attempts are bounded — so the composition
/// is tested on canned answers with no live actor and no network, and a model that cannot produce
/// one is reported rather than asked forever.
///
/// The check is the **same** one a `composition.spire` is held to: [`validate`]'s structural rules,
/// then [`crate::build::board_compat::check`] against the facts already in hand (no second catalogue
/// read, so the facts the prompt carried and the facts the answer is held to are the same facts).
/// A design this leg calls finished is therefore one the file reader and the reviewer will accept,
/// not a second reading that could drift.
///
/// **The brief's message contracts are carried, not asked for again.** [`promote_contracts`] runs on
/// each parsed answer before the check, so the `fields` a brief decided are in the design the model's
/// answer is validated as — including answers that declared none — and the one disagreement a model can
/// still have with a contract (a field's type) is a problem the repair turn is asked to settle.
///
/// The brief itself is the caller's input, so it is held to [`validate_brief`] here: a contract injects
/// structure into the design, and a brief that does not hold together cannot be repaired by a model
/// answering about a composition. That refusal happens before the first call, and it names what is wrong.
pub async fn compose_application<F, Fut>(
    brief: &DesignBrief,
    board: &BoardFacts,
    library: Option<&LibraryFacts>,
    name: &str,
    call: F,
) -> Result<ApplicationSpec, String>
where
    F: Fn(String) -> Fut,
    Fut: std::future::Future<Output = Result<String, String>>,
{
    if let Err(problems) = validate_brief(brief) {
        return Err(format!(
            "the brief does not hold together, so no model can carry it into a composition:\n  - {}",
            problems.join("\n  - ")
        ));
    }
    let request = compose_request(brief, board, library, name);
    let mut prompt = request.clone();
    let mut last_problems: Vec<String> = Vec::new();

    for attempt in 1..=MAX_DESIGN_ATTEMPTS {
        let answer = call(prompt.clone()).await.map_err(|e| {
            format!(
                "the composition request was not answered (attempt {attempt} of \
                 {MAX_DESIGN_ATTEMPTS}): {e}"
            )
        })?;
        let problems = match parse_spec(&answer) {
            // A parse failure is a problem like any other, so a model that answered in prose gets
            // told so and asked again rather than failing the whole compose phase on a habit.
            Err(parse_problem) => vec![parse_problem],
            Ok(mut spec) => {
                // **The brief's decisions, carried** — stage 0's message shapes become stage 1's
                // `fields` before the check, so the design that is validated is the design the brief
                // decided. A contract the answer contradicts is a problem like any other, which is what
                // makes the repair turn the place a disagreement is settled rather than an overwrite.
                let mut problems = promote_contracts(brief, &mut spec);
                if let Err(more) = validate(&spec) {
                    problems.extend(more);
                }
                problems.extend(crate::build::board_compat::check(&spec, board).problems);
                // **`source` is a claim about the library, and the library is right here.** The same
                // reconciliation `idf_apply_design` runs at scaffold time is run here, before the design
                // is written — so a component the design calls `existing` that the library does not carry
                // is a *repair problem* on this turn, not a refusal a round later when someone scaffolds.
                //
                // Gated on the library being known: with no library facts, `existing` is a claim about
                // nothing this leg can check, and the request already says to mark everything `stub`. The
                // `notices` are not carried — a `stub` the library already has is the ordinary state
                // `reconcile_sources` settles at apply time, not a disagreement about what exists.
                if let Some(library) = library {
                    problems.extend(
                        component_plan(&spec, |name| {
                            library
                                .components
                                .iter()
                                .any(|component| component.name == name)
                        })
                        .problems,
                    );
                }
                if problems.is_empty() {
                    return Ok(spec);
                }
                problems
            }
        };
        prompt = repair_request(&request, &answer, &problems);
        last_problems = problems;
    }

    Err(format!(
        "the compose phase produced no valid composition in {MAX_DESIGN_ATTEMPTS} attempts. The \
         last answer's problems were:\n  - {}",
        last_problems.join("\n  - ")
    ))
}

/// Carry a brief's **message contracts** into a parsed composition — the promotion
/// `docs/composition-stages.md` describes, and the half that note left as a proposal.
///
/// The stages narrow: the brief decides in prose *and* in `contracts` ([`BriefContract`]), the
/// decomposition names what exists, and the fill writes the members. The invariant between them is that a
/// later stage **refines a name the earlier one introduced and never re-decides it** — so a shape the
/// brief decided is carried here, before [`validate`] sees the design, rather than left for a person to
/// retype in the fill from a `decided` cell they read three steps ago.
///
/// Three rules, and each is that invariant applied to one case:
///
/// * a contract for a message the composition **never names** is not declared. [`validate`] refuses a
///   declaration nothing receives, carries or ports, so declaring it would fail the design for a
///   proposal the decomposition declined — and the brief's unused proposal is not part of this design;
/// * a message the composition **names but does not declare** gets the brief's declaration: its `fields`
///   in the brief's order, and the `description` that leads the generated type's doc comment. This is the
///   case the promotion exists for — the stub the scaffold would have written, stated;
/// * a message the composition **does declare** is refined rather than replaced: a field only the brief
///   names is added, a `type` or `description` the declaration left empty is filled from the brief, and a
///   field only the declaration names **stays**, because the decomposition is where the design refines.
///
/// The one thing that cannot be refined is a field whose `type` the two stages state **differently** —
/// that is the same decision made twice with two answers. It comes back as a problem for the repair turn
/// (which names the exact line to state), never as a silent overwrite, because a design that contradicts
/// its own brief is a design a person should see refused rather than quietly corrected.
///
/// Returns the problems, as [`validate`] does, so the compose loop can ask for one more answer.
fn promote_contracts(brief: &DesignBrief, spec: &mut ApplicationSpec) -> Vec<String> {
    let mut problems: Vec<String> = Vec::new();

    for contract in &brief.contracts {
        let name = message_type_name(contract.message.trim());
        if name.is_empty() {
            // Refused by `validate_brief`, which compose runs before the first call — a contract with no
            // message is the brief's problem, not the answer's.
            continue;
        }
        // **Does this design use the name at all?** The three ways a type is used, plus the wire contract
        // a phone discovers — every one of them is a place a declaration nothing names is refused.
        let used = spec.units.iter().any(|unit| match unit.kind {
            UnitKind::Actor => {
                message_type_name(unit.message.as_deref().unwrap_or_default()) == name
            }
            UnitKind::Stage => [unit.pulls.as_deref(), unit.pushes.as_deref()]
                .iter()
                .any(|port| message_type_name(port.unwrap_or_default()) == name),
            UnitKind::Component => false,
        }) || spec.messages.iter().any(|decl| {
            decl.kinds
                .iter()
                .any(|kind| message_type_name(kind) == name)
        }) || spec
            .network
            .as_ref()
            .and_then(|network| network.ble.as_ref())
            .is_some_and(|ble| {
                ble.characteristics.iter().any(|characteristic| {
                    characteristic
                        .messages
                        .iter()
                        .any(|message| message_type_name(message) == name)
                })
            });
        if !used {
            continue;
        }

        let Some(index) = spec
            .messages
            .iter()
            .position(|decl| message_type_name(&decl.id) == name)
        else {
            spec.messages.push(MessageDecl {
                id: contract.message.trim().to_string(),
                kinds: Vec::new(),
                fields: contract.fields.clone(),
                description: contract.description.clone(),
            });
            continue;
        };

        let decl = &mut spec.messages[index];
        // A **set** is a `std::variant` of its kinds, so the fields belong to the kind rather than to the
        // inbox. Nothing here can guess which kind the brief meant, so the design is refused with the
        // kinds it has to choose between.
        if !decl.kinds.is_empty() {
            problems.push(format!(
                "the brief decides the fields of '{}', but the composition declares it as a **set** of \
                 kinds ({}) — a set is a `std::variant` of other types, so state the fields on the kind \
                 the brief meant, or give the set another name",
                contract.message,
                decl.kinds.join(", ")
            ));
            continue;
        }
        for field in &contract.fields {
            let field_name = field.name.trim();
            if field_name.is_empty() {
                continue; // `validate_brief`'s problem, named there.
            }
            let decided = field
                .r#type
                .as_deref()
                .map(str::trim)
                .filter(|kind| !kind.is_empty());
            match decl
                .fields
                .iter_mut()
                .find(|held| held.name.trim() == field_name)
            {
                // The composition did not name the field, so the brief adds it — the refinement the
                // design did not make and the brief did.
                None => decl.fields.push(field.clone()),
                Some(held) => {
                    let stated = held
                        .r#type
                        .as_deref()
                        .map(str::trim)
                        .filter(|kind| !kind.is_empty());
                    match (stated, decided) {
                        (Some(stated), Some(decided)) if stated != decided => {
                            problems.push(format!(
                                "the field '{field_name}' of the message '{}' — the brief decided `{decided}` \
                                 and the composition states `{stated}`. The brief's shape is carried, not \
                                 re-decided: state it as `{{ \"name\": \"{field_name}\", \"type\": \
                                 \"{decided}\" }}`",
                                contract.message
                            ));
                        }
                        // The declaration stated the member and not its type, so the brief's hint is the
                        // only one there is — filling it in is refinement, not a contradiction.
                        (None, Some(decided)) => held.r#type = Some(decided.to_string()),
                        _ => {}
                    }
                    if held
                        .description
                        .as_deref()
                        .map(str::trim)
                        .unwrap_or("")
                        .is_empty()
                    {
                        if let Some(line) = field
                            .description
                            .as_deref()
                            .map(str::trim)
                            .filter(|line| !line.is_empty())
                        {
                            held.description = Some(line.to_string());
                        }
                    }
                }
            }
        }
        if decl
            .description
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .is_empty()
        {
            if let Some(line) = contract
                .description
                .as_deref()
                .map(str::trim)
                .filter(|line| !line.is_empty())
            {
                decl.description = Some(line.to_string());
            }
        }
    }

    problems
}

/// The board a design request names, from the `board` object a caller passed.
///
/// Refused rather than defaulted: the chip and the BSP decide the pin map, the dependency set and the
/// compile target, so a guess at either is a build that fails on hardware. `hal` is genuinely optional
/// — plenty of applications are written against the BSP alone.
pub fn board_from_json(value: &serde_json::Value) -> Result<BoardChoice, String> {
    let board: BoardChoice = serde_json::from_value(value.clone()).map_err(|e| {
        format!(
            "`board` is not a board ({e}): it needs a `chip`, and a `bsp` when the board has one"
        )
    })?;
    // The **catalogue id**, when the caller knows one. Checked for shape and not for existence: an
    // id is `boards/<id>.yaml`'s `id`, so a space or a slash in it is a name no catalogue entry can
    // have — while whether *this machine* holds the entry is a catalogue question, asked where the
    // board's wiring is read (`crate::build::board_compat`).
    if !board.board.trim().is_empty() && !is_identifier(board.board.trim()) {
        return Err(format!(
            "`board.board` is not a board id: '{}' — it is the `id` of an entry in the board \
             catalogue (`boards/<id>.yaml`, such as `m5stack-core-s3`), and it is what a design's \
             resources are resolved against",
            board.board.trim()
        ));
    }
    if board.chip.trim().is_empty() {
        return Err(
            "`board` needs a `chip` — it decides the compile target, and a guess at it is a build that \
             fails on hardware. A board with a published BSP wants one too; most have none, and for those \
             Spire generates its own backend"
                .to_string(),
        );
    }
    // **The shape of the two names, which nothing used to check.** They are entered by hand and then
    // carried verbatim: the chip routes the build, and the BSP becomes the *key* of a dependency in the
    // application's `main/idf_component.yml`. A trailing comma, a space or a stray slash there is not a
    // slight inaccuracy — it is a manifest the component manager cannot resolve, and a build that fails
    // *before the compiler sees a line of C++*, which is how a live run's invented component APIs went
    // unreported: the repair turn was handed output with no `error:` line in it and answered, correctly
    // and uselessly, that there was nothing to repair.
    //
    // What this is not: a check that the board *exists*. `m5stack/cores3` is a well-formed name and no
    // component, and telling those apart needs the registry — which is what a board picker over the
    // catalogue would be for. This refuses what cannot be a name at all.
    if !is_identifier(board.chip.trim()) {
        return Err(format!(
            "`board.chip` is not a chip name: '{}' — it is a bare identifier such as `esp32s3`, and it \
             decides the build target",
            board.chip.trim()
        ));
    }
    if !board.bsp.trim().is_empty() && !is_component_name(board.bsp.trim()) {
        return Err(format!(
            "`board.bsp` is not a component name: '{}' — a BSP is a registry component, written \
             `namespace/name` or as the name its SDK uses (`m5stack_core_s3`), and this becomes a key in \
             the application's `main/idf_component.yml`. A comma, a space or a stray slash there is a \
             manifest that cannot resolve",
            board.bsp.trim()
        ));
    }
    // **The build facts**, which the generator copies **verbatim** into `sdkconfig.defaults`: one
    // `KEY=VALUE` per line, and nothing that could end a line early. A stray newline in an entry is
    // not a formatting quirk — it is a second, unintended symbol in a file `idf.py` reads, which is
    // why the shape is checked rather than trusted.
    for line in &board.sdkconfig {
        if !is_kconfig_line(line) {
            return Err(format!(
                "`board.sdkconfig` has a line that is not a Kconfig setting: {line:?} — each is one \
                 `KEY=VALUE` (`CONFIG_ESP32P4_REV_MIN_100=y`), written to `sdkconfig.defaults`, so a \
                 missing `=` or an embedded newline is a build that configures something else"
            ));
        }
    }
    Ok(board)
}

/// Whether `text` is one **Kconfig setting**: `KEY=VALUE`, on one line.
///
/// The generated `sdkconfig.defaults` takes these verbatim, so what is refused here is a line that
/// would not be one setting once written: no `=`, a key that is not a symbol, nothing after the `=`,
/// or a control character (a newline, a tab) that ends the line early and turns the rest into a
/// second symbol.
fn is_kconfig_line(text: &str) -> bool {
    let line = text.trim();
    let Some((key, value)) = line.split_once('=') else {
        return false;
    };
    let key = key.trim();
    !key.is_empty()
        && !value.trim().is_empty()
        && key
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '_')
        && !line.chars().any(char::is_control)
}

/// A chip, or one half of a component name: letters, digits, `.`, `_`, `-`. Nothing else.
fn is_identifier(text: &str) -> bool {
    !text.is_empty()
        && text.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-')
        })
}

/// Whether `text` is a **message field's name**: a bare C++ identifier — a letter or `_`, then letters,
/// digits or `_`.
///
/// Stricter than [`is_identifier`], and deliberately: a field's name is the member of a generated
/// `struct`, so a `.` or a `-` in it is not a naming style this check dislikes but a compile error the
/// design would otherwise hand to the fill.
fn is_field_name(text: &str) -> bool {
    let mut characters = text.chars();
    match characters.next() {
        Some(first) if first.is_ascii_alphabetic() || first == '_' => {
            characters.all(|character| character.is_ascii_alphanumeric() || character == '_')
        }
        _ => false,
    }
}

/// Whether `name` is a registry **component name**: an optional `namespace/`, then a name.
///
/// Deliberately not "must be namespaced": the board catalogue stores the BSP as its SDK writes it
/// (`m5stack_core_s3`) and the registry form adds the namespace (`espressif/m5stack_core_s3`), so both
/// are legitimate answers and refusing either would refuse a board.
fn is_component_name(name: &str) -> bool {
    match name.split_once('/') {
        Some((namespace, rest)) => is_identifier(namespace) && is_identifier(rest),
        None => is_identifier(name),
    }
}

/// The framework an application **states** in its `CMakeLists.txt`, if it states one.
///
/// `Ok(None)` when the file says nothing, which is ordinary: an application made before the design
/// phase existed, or one whose design has not run. `Err` when it states a value this does not know —
/// that is not a missing fact but a *wrong* one, and a reader that quietly ignored it would run a
/// composition the application's own file says it did not choose.
///
/// A **comment** stating a framework is not a statement: `# set(SPIRE_APPLICATION_FRAMEWORK actors)`
/// is a note to a reader, and treating it as a choice would make a comment load-bearing.
pub fn declared_framework(contents: &str) -> Result<Option<ApplicationFramework>, String> {
    let key = format!("set({APPLICATION_FRAMEWORK_KEY}");
    let Some(value) = contents.lines().find_map(|line| {
        let rest = line.trim().strip_prefix(&key)?;
        Some(rest.trim_end_matches(')').trim().to_string())
    }) else {
        return Ok(None);
    };
    framework_from_name(&value).map(Some)
}

/// The framework a caller pinned, by name — or `None` when it left the choice to the design.
///
/// A name this does not know is a refusal here for the same reason an unknown framework is one in
/// [`parse_spec`]: adding a framework is adding a `main/` template, a decomposition idiom and a host
/// test, so accepting the name would promise something that does not exist.
pub fn framework_from_name(name: &str) -> Result<ApplicationFramework, String> {
    serde_json::from_value(serde_json::Value::String(name.to_string())).map_err(|_| {
        format!("'{name}' is not a framework this knows (actors, ramen), so it is not one to design for")
    })
}

/// A component a design asks a library to **gain**: a stub to write, with everything
/// `idf_add_component` needs to write it well.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComponentStub {
    pub name: String,
    /// What it is — which is what decides its skeleton. See `idf_projects::ComponentKind`.
    pub role: ComponentRole,
    /// A driver's bus. Absent for a library, which names no device.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bus: Option<String>,
}

/// A component the application **depends on** rather than writes: its registry name, and the local
/// name the composition speaks.
///
/// A published component belongs to neither the library nor `main/` — it is a managed dependency, so
/// the scaffold writes it into the application's `main/idf_component.yml` and the library neither
/// owns it nor stubs it. The two names are kept apart because they are different things: `name` is
/// the unit id a reviewer and a `uses` refer to, and `registry` is what the component manager
/// resolves.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublishedComponent {
    /// The local name — the unit id, which is what `uses` and the review speak.
    pub name: String,
    /// The registry's own `namespace/name`, as `idf_component.yml` needs it.
    pub registry: String,
}

/// What a design asks a component library to contain, set against what the library already has.
///
/// Four lists rather than a `bool`, because the third one is the point: a design and a library can
/// *disagree* — "the library already has this" when it does not — and which of the two is wrong is a
/// person's call. Filling the gap silently would write a component the design never asked to be
/// written; ignoring it would leave an application that cannot build.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComponentPlan {
    /// To write: the components the design names and the library does not have.
    pub add: Vec<ComponentStub>,
    /// Already there, so there is nothing to do — the ordinary case for `source: existing`, and the
    /// idempotent case for applying a design twice.
    pub present: Vec<String>,
    /// **Managed dependencies** resolved from the registry: the components the design marked
    /// `published`. They belong to the application's manifest, not to the library.
    pub published: Vec<PublishedComponent>,
    /// The design's `source` claims the library **contradicts** — a component it says it still has to
    /// write, that the library already carries.
    ///
    /// A notice rather than a problem, and the distinction is the whole of it: writing the stub is
    /// *idempotent*, so a design whose stubs were written in an earlier round is in the ordinary state
    /// here and nothing has gone wrong. What is wrong is the word: the scaffold's wiring is written
    /// only for a component that already exists (`idf_projects::unit_devices`), so a design that goes
    /// on calling it a `stub` is how a device loses its handle. Said here — where the library's answer
    /// and the design's claim are both in hand — so the author can state `existing` and
    /// [`reconcile_sources`] has less to correct.
    #[serde(default)]
    pub notices: Vec<String>,
    /// The design and the library disagree. Stated, never resolved.
    pub problems: Vec<String>,
}

/// One `source` claim a library **contradicted**: the component, and what the design said about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceCorrection {
    /// The unit, as `uses`, the wiring and the component directory spell it.
    pub id: String,
    /// What the design said before it was corrected — `Some(Stub)`, or `None` for a component whose
    /// source was left unstated. Never `existing` or `published`: neither is a claim about this
    /// library. Kept so the report can say *what* was wrong rather than only that something was.
    pub stated: Option<UnitSource>,
}

impl SourceCorrection {
    /// The rule, in one sentence — one wording, so the wizard, the log and the author's next read all
    /// say the same thing about the same correction.
    ///
    /// Plain words, deliberately: the person reading this is not the person who wrote the enum. What
    /// the design said, what is true, the one word to change — and, once, *why the word matters*,
    /// because "a component left as a `stub` is never connected" is the reason this is not cosmetic.
    pub fn sentence(&self) -> String {
        let stated = match self.stated {
            Some(UnitSource::Stub) => "`stub` (\"still to be written\")",
            None => "with no `source` stated",
            // Not reachable: `reconcile_sources` only corrects a claim that is not already `existing`
            // and never touches a `published` dependency. Stated rather than panicked, because a
            // report is not a place to fail a build.
            Some(UnitSource::Existing | UnitSource::Published) => "`existing`",
        };
        format!(
            "`{}` is marked {stated} in the design, but the library already contains a component \
             with that name — so it is `existing`. Change its `source` to `existing`: a component \
             left as a `stub` is never connected, so the device it names would be silently missing.",
            self.id
        )
    }
}

/// **Set a design's `source` claims against the library it is built against**, and say what moved.
///
/// A design states, for every component it names, whether the library already has it (`existing`) or
/// whether it is a `stub` to be written. That is a claim about a tree, and a claim can be wrong. The
/// expensive direction is the one this fixes: a component the library **does** carry, that the design
/// calls a stub. Nothing refuses it — a stub an earlier round wrote is an ordinary state — but the
/// scaffold's wiring is written only for a component that exists (`idf_projects::unit_devices`), so
/// the device silently loses its handle and the application compiles against a constructor nothing
/// calls. That is not a wording problem; it is a product that cannot reach its own hardware.
///
/// So every **component** unit that
///
/// * is not already `existing` and is not `published`,
/// * whose same-named resource is reached `via: library`, and
/// * whose name `has` says the library carries,
///
/// is set to `existing`, and returned so the caller can say so rather than correct it in silence.
///
/// Two things are deliberately out of reach. A `published` component is a **managed dependency**, not
/// a component of this library, so a library that has a directory by that name is a *conflict*
/// [`component_plan`] reports — not a `source` to rewrite. And a resource reached any other way
/// (`via: board`, or a unit with no resource at all) makes no claim about this library.
pub fn reconcile_sources(
    application: &mut ApplicationSpec,
    has: impl Fn(&str) -> bool,
) -> Vec<SourceCorrection> {
    // Read before the mutable walk: a unit's resource is what decides whether its `source` is a claim
    // about this library at all, and the two lists cannot be borrowed at once.
    let library_parts: Vec<String> = application
        .resources
        .iter()
        .filter(|resource| resource.via == Some(ResourceVia::Library))
        .map(|resource| resource.name.clone())
        .collect();

    let mut corrected = Vec::new();
    for unit in &mut application.units {
        if unit.kind != UnitKind::Component
            || unit.source == Some(UnitSource::Existing)
            || unit.source == Some(UnitSource::Published)
        {
            continue;
        }
        if !library_parts.iter().any(|name| *name == unit.id) || !has(&unit.id) {
            continue;
        }
        corrected.push(SourceCorrection {
            id: unit.id.clone(),
            stated: unit.source,
        });
        unit.source = Some(UnitSource::Existing);
    }
    corrected
}

/// One `type` a library **answered**: the component, and the class its header declares.
///
/// The design states a component's type when its author knows it (`type: rolling_average::RollingAverage`),
/// and a composed design usually does not: the model that wrote the decomposition named a component the
/// library carries, and the class is in the library's own file. So the answer is read from there — the same
/// "read the header, never predict the id" rule `idf_projects::qualified_types` already follows — and this
/// is what the report says when it was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeSettlement {
    /// The component, as `uses` and the component directory spell it.
    pub id: String,
    /// The class its header declares, namespaced as a caller writes it.
    pub type_name: String,
}

impl TypeSettlement {
    /// The rule in one sentence, in the voice [`SourceCorrection::sentence`] uses: what was missing, what
    /// the library says, and why the word matters.
    pub fn sentence(&self) -> String {
        format!(
            "`{}` states no `type`, and the library's `{}.hpp` declares `{}` — so it is that. Add \
             `type: {}` to `{}` in the design: a unit holds the component it wraps as a member of that \
             class, and a component whose class is not stated is held by nothing, so the actor that \
             uses it has nowhere to keep it.",
            self.id, self.id, self.type_name, self.type_name, self.id
        )
    }
}

/// **Set a wrapped component's `type` from the library's own header**, and say what moved.
///
/// `type_of` answers "which class does the library's `<id>.hpp` declare" — a closure rather than a path,
/// for the reason [`component_plan`]'s `has` is one: this is a pure function of the design and one fact
/// about a tree, so it is testable without a tree.
///
/// Only what is *held* is settled: a **library** component that some actor or stage names in `uses`. A
/// driver is not here — its class reaches the application through a `BusHandle` the device scaffolding
/// writes, and `rolling_average`-style holding is not its shape. And a component whose type the design
/// **does** state is left exactly as it is: the design's word wins over the library's file, because a
/// person who wrote a class name has a reason the scaffold cannot see.
pub fn reconcile_types(
    application: &mut ApplicationSpec,
    type_of: impl Fn(&str) -> Option<String>,
) -> Vec<TypeSettlement> {
    let held: BTreeSet<String> = application
        .units
        .iter()
        .filter(|unit| matches!(unit.kind, UnitKind::Actor | UnitKind::Stage))
        .flat_map(|unit| unit.uses.iter().cloned())
        .collect();
    let mut settled = Vec::new();
    for unit in &mut application.units {
        if unit.kind != UnitKind::Component
            || unit.role != Some(ComponentRole::Library)
            || !held.contains(&unit.id)
        {
            continue;
        }
        if unit
            .type_name
            .as_deref()
            .map(str::trim)
            .is_some_and(|stated| !stated.is_empty())
        {
            continue;
        }
        let Some(type_name) = type_of(&unit.id) else {
            continue;
        };
        settled.push(TypeSettlement {
            id: unit.id.clone(),
            type_name: type_name.clone(),
        });
        unit.type_name = Some(type_name);
    }
    settled
}

/// Reconcile a design's components with the library they belong to.
///
/// `has` answers "does the library already have a component by this name" — a closure rather than a
/// path, because this is a pure function of the design and one fact about the tree, and that is what
/// makes it testable without a library on disk.
///
/// Composing units are not components and are not here: an actor is written into the application's
/// `main/`, not into the library. Neither are a driver's bus and address — a component owns no
/// address, which is the rule that keeps it reusable, so they stay the application's, in the
/// resource that declares the device.
pub fn component_plan(application: &ApplicationSpec, has: impl Fn(&str) -> bool) -> ComponentPlan {
    let mut plan = ComponentPlan::default();
    for unit in application
        .units
        .iter()
        .filter(|unit| unit.kind == UnitKind::Component)
    {
        // A **published** component is a managed dependency, not something the library writes: it is
        // read out of the registry at build time by the application's manifest, so it is never stubbed
        // and the library is never asked for it. Handled before `has`, deliberately — a local component
        // of the same name is a *conflict*, not a reason to skip the dependency.
        if unit.source == Some(UnitSource::Published) {
            match unit.registry.as_deref().map(str::trim) {
                Some(registry) if !registry.is_empty() => {
                    if has(&unit.id) {
                        plan.problems.push(format!(
                            "the design says '{}' is published ({registry}) and the library also has a \
                             component by that name — a managed dependency and a local component cannot \
                             share one name, so one of the two is wrong",
                            unit.id
                        ));
                    } else {
                        plan.published.push(PublishedComponent {
                            name: unit.id.clone(),
                            registry: registry.to_string(),
                        });
                    }
                }
                // `validate` refuses this, so reaching it means a plan was asked for from a spec nobody
                // checked: said rather than guessed.
                _ => plan.problems.push(format!(
                    "'{}' is published but names no registry component, so there is nothing to depend on",
                    unit.id
                )),
            }
            continue;
        }
        let Some(role) = unit.role else {
            // `validate` refuses this, so reaching it means a plan was asked for from a spec nobody
            // checked: said rather than guessed, because the role is what decides the skeleton.
            plan.problems.push(format!(
                "'{}' is a component with no role, so there is no shape to write",
                unit.id
            ));
            continue;
        };
        if has(&unit.id) {
            // The library carries it, so there is nothing to write — and that is the answer whether
            // the design said `existing` or not, because a stub an earlier round wrote is ordinary.
            // What is *not* ordinary is the word the design still uses: the scaffold's wiring is
            // written only for `existing` (`idf_projects::unit_devices`), so a design that goes on
            // calling a component the library carries a `stub` is how a device loses its handle. Said
            // as a notice rather than a problem — nothing here is wrong, and `reconcile_sources` is
            // what settles it — so the author can state `existing` where it is true.
            if unit.source != Some(UnitSource::Existing) {
                plan.notices.push(format!(
                    "the library already contains '{}', but this design marks it as still to be \
                     written — mark it `source: existing` so it gets connected",
                    unit.id
                ));
            }
            plan.present.push(unit.id.clone());
            continue;
        }
        match unit.source {
            Some(UnitSource::Existing) => plan.problems.push(format!(
                "the design says the library already has '{}' and it does not — add it (marking it \
                 `stub`, as one the design asks to be written) or design it out",
                unit.id
            )),
            // `stub` is the plain case. A component whose source was left unstated is treated the
            // same way, deliberately: the alternative is a component nobody ever writes.
            _ => plan.add.push(ComponentStub {
                name: unit.id.clone(),
                role,
                bus: unit.bus.clone(),
            }),
        }
    }
    plan
}

/// The **worked examples** — the decompositions that pin the schema, in the two frameworks.
///
/// They are public because they are documentation as much as fixtures: the schema is easiest to
/// understand by reading an application that passed it, and a *change* to a rule that breaks one of
/// these is a change to the design of both real applications. The tests in this module and the
/// creation flow's tests both use them, so there is exactly one copy of each.
pub mod examples {
    /// **The first application**: a PM2.5 meter on an M5Stack CoreS3, with a custom module carrying an
    /// SPS30 (particulates) and a GY213V/SHT20 (temperature and humidity), a battery block and a touch
    /// screen.
    ///
    /// It is the canonical *actors* decomposition, and the reason is the one the rule names: a touch
    /// screen, a reading a second, a battery gauge. `sps30` is a driver the library does not have (a
    /// stub to write), `rolling_average` is one it does, and `air_quality` is the few lines that wrap it
    /// — which is exactly what "an actor is the application's composition" means.
    pub const PM25_METER: &str = r#"
    {
      "framework": "actors",
      "justification": "a touch UI, a reading a second and a battery gauge — interactive, human timescale",
      "board": { "board": "m5stack-core-s3", "chip": "esp32s3", "bsp": "m5stack_core_s3", "hal": "m5unified" },
      "resources": [
        { "name": "sps30", "role": "sensing.particulate", "via": "library",
          "bus": "grove.a", "address": "0x69" },
        { "name": "sht20", "role": "sensing.temperature", "via": "library",
          "bus": "grove.a", "address": "0x40" }
      ],
      "units": [
        { "id": "sps30", "kind": "component", "role": "driver", "source": "stub",
          "provides": "PM1/2.5/4/10 readings", "bus": "i2c" },
        { "id": "sht20", "kind": "component", "role": "driver", "source": "stub",
          "provides": "temperature and humidity", "bus": "i2c" },
        { "id": "rolling_average", "kind": "component", "role": "library", "source": "existing",
          "type": "rolling_average::RollingAverage", "provides": "a rolling window" },
        { "id": "sampler", "kind": "actor", "message": "Tick", "state": "reads both sensors",
          "uses": ["sps30", "sht20"], "sends_to": ["air_quality"] },
        { "id": "air_quality", "kind": "actor", "message": "Reading", "state": "the rolling average",
          "uses": ["rolling_average"], "sends_to": ["view"] },
        { "id": "view", "kind": "actor", "message": "Report", "state": "the LVGL screen",
          "sends_to": [] },
        { "id": "touch", "kind": "actor", "message": "Gesture", "state": "menu and calibration",
          "sends_to": ["view", "sampler"] },
        { "id": "power", "kind": "actor", "message": "Tick", "state": "the battery gauge",
          "sends_to": ["view"] }
      ],
      "wiring": [
        "sampler -> air_quality", "air_quality -> view", "touch -> view",
        "touch -> sampler", "power -> view"
      ]
    }
    "#;

    /// **The PM2.5 meter with data flow**: the same decomposition as [`PM25_METER`], with the two
    /// messages its own path carries **declared** — `Reading` has the particulate value the sampler
    /// sends, and `Report` has the average the meter computes.
    ///
    /// It is the fill measurement's **deep** fixture: the shallow one proves a unit's shape, and this
    /// one is what asks whether a fill can carry a value through it. Kept beside the shallow example
    /// rather than replacing it, because a rate from one is only comparable with the other if both
    /// still exist.
    pub const PM25_METER_DEEP: &str = r#"
    {
      "framework": "actors",
      "justification": "a touch UI, a reading a second and a battery gauge — interactive, human timescale",
      "board": { "board": "m5stack-core-s3", "chip": "esp32s3", "bsp": "m5stack_core_s3", "hal": "m5unified" },
      "resources": [
        { "name": "sps30", "role": "sensing.particulate", "via": "library",
          "bus": "grove.a", "address": "0x69" },
        { "name": "sht20", "role": "sensing.temperature", "via": "library",
          "bus": "grove.a", "address": "0x40" }
      ],
      "messages": [
        { "id": "Reading", "description": "one particulate sample on its way to the verdict",
          "fields": [
            { "name": "pm_2_5", "type": "float", "description": "the PM2.5 concentration, µg/m³" }
          ] },
        { "id": "Report", "description": "the verdict the screen shows",
          "fields": [
            { "name": "average", "type": "float", "description": "the rolling average the meter computed" }
          ] }
      ],
      "units": [
        { "id": "sps30", "kind": "component", "role": "driver", "source": "stub",
          "provides": "PM1/2.5/4/10 readings", "bus": "i2c" },
        { "id": "sht20", "kind": "component", "role": "driver", "source": "stub",
          "provides": "temperature and humidity", "bus": "i2c" },
        { "id": "rolling_average", "kind": "component", "role": "library", "source": "existing",
          "type": "rolling_average::RollingAverage", "provides": "a rolling window" },
        { "id": "sampler", "kind": "actor", "message": "Tick", "state": "reads both sensors",
          "uses": ["sps30", "sht20"], "sends_to": ["air_quality"] },
        { "id": "air_quality", "kind": "actor", "message": "Reading", "state": "the rolling average",
          "uses": ["rolling_average"], "sends_to": ["view"] },
        { "id": "view", "kind": "actor", "message": "Report", "state": "the LVGL screen",
          "sends_to": [] },
        { "id": "touch", "kind": "actor", "message": "Gesture", "state": "menu and calibration",
          "sends_to": ["view", "sampler"] },
        { "id": "power", "kind": "actor", "message": "Tick", "state": "the battery gauge",
          "sends_to": ["view"] }
      ],
      "wiring": [
        "sampler -> air_quality", "air_quality -> view", "touch -> view",
        "touch -> sampler", "power -> view"
      ]
    }
    "#;

    /// **The third application**: an AI insect trap on an ESP32-P4-NANO — **a video/AI pipeline only**:
    /// a camera, a YOLOv8n detector through ESP-DL, the stages between them, and a last one that
    /// **saves an image** of each detection. There is no actuator and no GPIO: the pipeline's product is
    /// a stored image, not a pin going high.
    ///
    /// It is the canonical *ramen* decomposition: frames flow through stages at machine rate, and the
    /// chain is a DAG. Note the two ends — `capture` has only `pushes` because a frame pump reads a
    /// device rather than being handed a value, and `save_image` has only `pulls` because the verdicts
    /// are where the flow ends.
    ///
    /// **`capture` states no `every_ms`, and that is the design's answer rather than a gap.** A period is
    /// how often `main/`'s pump calls the chain's source stage, and this chain's cadence is the camera's:
    /// one pass per frame delivered, so the pump runs as fast as the chain allows and the design states no
    /// clock. A two-minute air-quality meter is the other case — it says `every_ms: 120000` and gets a
    /// loop that keeps it.
    ///
    /// **The camera is the board's**, and that is why it is not written down: the BSP carries the
    /// MIPI-CSI camera along with the pins, the display and the dependency set, so by the board
    /// paragraph's own rule it is *neither a unit nor a declared resource* — `capture` reads it
    /// through the board. Which leaves `esp_dl` as the application's only unit.
    ///
    /// And it is the canonical **`published`** component: `esp_dl` is not written here at all — the
    /// runtime is Espressif's, and the application *depends on* it (`espressif/esp-dl`), which the
    /// scaffold writes into `main/idf_component.yml` rather than stubbing. So there is **no `stub` at
    /// all**: a video/AI pipeline's own code is its stages, which are the application's.
    pub const INSECT_TRAP: &str = r#"
    {
      "framework": "ramen",
      "justification": "camera frames flow through a detection pipeline at machine rate",
      "board": { "chip": "esp32p4", "bsp": "waveshare/esp32_p4_nano", "hal": "bsp" },
      "units": [
        { "id": "esp_dl", "kind": "component", "role": "library", "source": "published",
          "registry": "espressif/esp-dl", "provides": "the YOLOv8n inference runtime" },
        { "id": "capture", "kind": "stage", "pushes": "frames" },
        { "id": "preprocess", "kind": "stage", "pulls": "frames", "pushes": "tensors" },
        { "id": "detector", "kind": "stage", "uses": ["esp_dl"], "pulls": "tensors", "pushes": "detections" },
        { "id": "classifier", "kind": "stage", "pulls": "detections", "pushes": "verdicts" },
        { "id": "save_image", "kind": "stage", "pulls": "verdicts" }
      ],
      "wiring": [
        "capture -> preprocess", "preprocess -> detector",
        "detector -> classifier", "classifier -> save_image"
      ]
    }
    "#;
    /// **The canonical *ramen* chain a stage's fill is measured on**: a source stage `read` that wraps a
    /// driver, and one consumer `show`. It is the fixture the stage half of the fill measurement builds —
    /// the actor arm uses [`PM25_METER`] — so it lives here, beside the worked examples, rather than
    /// being copied into each test that needs a chain.
    ///
    /// The driver is `existing` (the library the application names must hold it) and the board is stated
    /// the way every worked example states one, because a request is assembled from the design **on
    /// disk**, through `read_application`, and that reads a design `validate` accepts.
    pub const RAMEN_STAGE_CHAIN: &str = r#"{
      "framework": "ramen",
      "board": { "board": "m5stack-core-s3", "chip": "esp32s3", "bsp": "m5stack_core_s3", "hal": "m5unified" },
      "resources": [
        { "name": "sen66", "role": "sensing.temperature", "via": "library",
          "bus": "grove.a", "address": "0x6B" }
      ],
      "units": [
        { "id": "sen66", "kind": "component", "role": "driver", "source": "existing",
          "bus": "i2c" },
        { "id": "read", "kind": "stage", "uses": ["sen66"], "pushes": "readings" },
        { "id": "show", "kind": "stage", "pulls": "readings" }
      ],
      "wiring": ["read -> show"]
    }"#;

    /// **The PM2.5 meter's brief**: the same application as [`PM25_METER`], read out of the description
    /// *before* the board and the decomposition are chosen. It names the capabilities the application
    /// needs, the units it expects, and the description **read against each of the six points** — five
    /// answered by the text (`said`), the sixth decided by the model (`decided`), and **no forks**,
    /// because nothing in this description leaves a decision that would change what the application is
    /// given. It never names a board, a resource or a wiring edge, which is exactly the line the brief is
    /// drawn along.
    ///
    /// [`LOGGER_BRIEF`] is its counterpart: the same shape with one genuine decision left open, which is
    /// what a `forks` entry is for.
    pub const PM25_BRIEF: &str = r#"
    {
      "summary": "A PM2.5 meter with a touch screen: it samples particulate, temperature and humidity, shows the reading and a rolling average, and reports the battery.",
      "framework": "actors",
      "requires": ["sensing.particulate", "sensing.temperature", "sensing.humidity", "media.display", "media.touch", "power.battery"],
      "suggests": ["sampler", "air_quality", "view", "touch", "power"],
      "points": [
        { "point": "purpose",   "said": "reads particulate, temperature and humidity and shows them on a touch screen" },
        { "point": "senses",    "said": "particulate, temperature and humidity, about once a second" },
        { "point": "acts_on",   "said": "the display, and the touch screen it is driven by" },
        { "point": "reacts_to", "said": "a periodic tick, and a tap on the screen" },
        { "point": "timing",    "said": "a reading a second on one side, a human-rate UI on the other" },
        { "point": "missing",   "said": "", "decided": "a screen that says the reading is unavailable, keeping the last value" }
      ]
    }
    "#;

    /// **The data logger's brief**: a description that leaves one real decision open — **where the
    /// readings go** — so it is the shape a `forks` entry exists for. The two answers need different
    /// capabilities (`storage.sd` against `radio.wifi`) and different units, which is exactly the test a
    /// fork has to pass: if the answer would not change what the application is given, the brief decides
    /// it and says so in `decided` instead of offering it.
    ///
    /// Note what it does **not** do: it never asks the person anything in prose. The fork is two buttons,
    /// and picking one adds the paths that answer brings.
    pub const LOGGER_BRIEF: &str = r#"
    {
      "summary": "A temperature logger: it reads a sensor every minute and keeps the readings for later.",
      "framework": "actors",
      "requires": ["sensing.temperature"],
      "suggests": ["sampler"],
      "points": [
        { "point": "purpose",   "said": "reads a temperature every minute and keeps the readings" },
        { "point": "senses",    "said": "temperature, once a minute" },
        { "point": "acts_on",   "said": "", "decided": "a status LED, and the log itself" },
        { "point": "reacts_to", "said": "a periodic tick" },
        { "point": "timing",    "said": "one reading a minute, far below any UI rate" },
        { "point": "missing",   "said": "", "decided": "a missed read is skipped rather than queued" }
      ],
      "forks": [
        { "point": "purpose",
          "question": "Where do the readings go?",
          "choices": [
            { "label": "SD card", "requires": ["storage.sd"], "suggests": ["logger"] },
            { "label": "WiFi upload", "requires": ["radio.wifi"], "suggests": ["uploader"] }
          ] }
      ]
    }
    "#;
}

#[cfg(test)]
mod tests {
    use super::examples::{INSECT_TRAP, LOGGER_BRIEF, PM25_BRIEF, PM25_METER};
    use super::*;
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    fn spec(json: &str) -> ApplicationSpec {
        parse_spec(json).unwrap_or_else(|e| panic!("{e}"))
    }

    /// Every problem a fault produces, with the fault made by rewriting the working spec — so each
    /// negative case is one line, and the fixture it breaks stays visible.
    fn refusal(json: &str, from: &str, to: &str) -> Vec<String> {
        let broken = json.replace(from, to);
        assert_ne!(broken, json, "'{from}' is not in the fixture");
        validate(&spec(&broken)).expect_err("expected the spec to be refused")
    }

    fn refused(problems: &[String], needle: &str) {
        assert!(
            problems.iter().any(|p| p.contains(needle)),
            "no problem mentioned '{needle}': {problems:#?}"
        );
    }

    #[test]
    fn the_pm25_meter_decomposes_into_actors() {
        let spec = spec(PM25_METER);
        assert_eq!(spec.framework, ApplicationFramework::Actors);
        assert_eq!(spec.board.chip, "esp32s3");
        assert_eq!(spec.board.bsp, "m5stack_core_s3");
        assert_eq!(spec.board.hal, "m5unified");
        validate(&spec).expect("the canonical actors decomposition validates");

        // What a reviewer reads first: the two drivers the library does not have, the one it does, and
        // the actor that wraps it.
        let by_id = |id: &str| spec.units.iter().find(|u| u.id == id).expect(id);
        assert_eq!(by_id("sps30").role, Some(ComponentRole::Driver));
        assert_eq!(by_id("sps30").source, Some(UnitSource::Stub));
        assert_eq!(by_id("rolling_average").role, Some(ComponentRole::Library));
        assert_eq!(by_id("rolling_average").source, Some(UnitSource::Existing));
        assert_eq!(
            by_id("air_quality").uses,
            vec!["rolling_average".to_string()]
        );
        assert_eq!(by_id("air_quality").message.as_deref(), Some("Reading"));
    }

    #[test]
    fn the_insect_trap_decomposes_into_stages() {
        let spec = spec(INSECT_TRAP);
        assert_eq!(spec.framework, ApplicationFramework::Ramen);
        validate(&spec).expect("the canonical ramen decomposition validates");

        let by_id = |id: &str| spec.units.iter().find(|u| u.id == id).expect(id);
        assert!(by_id("capture").pushes.is_some() && by_id("capture").pulls.is_none());
        assert!(by_id("save_image").pulls.is_some() && by_id("save_image").pushes.is_none());
        // The camera is the **board's** — the BSP carries it — so it is neither a unit nor a declared
        // resource, and the source stage names nothing: it reads the device through the board.
        assert!(by_id("capture").uses.is_empty());
        // The one unit is the published runtime, which the detector wraps.
        assert_eq!(spec.units.len(), 6);
        assert_eq!(by_id("detector").uses, vec!["esp_dl".to_string()]);
    }
    /// A design whose actor receives a **message-set**: a supervisor that reacts to three kinds of
    /// message. Everything else about it is ordinary, so each fault below is the one line it breaks.
    const SUPERVISED_TRIAGE: &str = r#"{
      "framework": "actors",
      "justification": "a supervisor that reacts to a reading, a command and a heartbeat",
      "board": { "chip": "esp32s3", "bsp": "m5stack_core_s3" },
      "resources": [
        { "name": "sensor", "role": "sensing.temperature", "via": "library", "bus": "i2c" }
      ],
      "messages": [
        { "id": "supervision", "kinds": ["Reading", "Command", "Heartbeat"] }
      ],
      "units": [
        { "id": "sensor", "kind": "component", "role": "driver", "source": "stub", "bus": "i2c",
          "provides": "a reading" },
        { "id": "supervisor", "kind": "actor", "message": "supervision", "uses": ["sensor"],
          "state": "the last reading" },
        { "id": "view", "kind": "actor", "message": "Command" }
      ],
      "wiring": [ "supervisor -> view" ]
    }"#;

    #[test]
    fn a_message_set_is_the_several_kinds_one_actor_receives() {
        let spec = spec(SUPERVISED_TRIAGE);
        validate(&spec).expect("a set received by an actor validates");

        // The set is the id an actor's `message` speaks; its kinds are types of their own, so a kind a
        // second actor names on its own (`view` and `Command`) is one type, not two.
        assert_eq!(spec.messages.len(), 1);
        let set = spec.message_set("supervision").expect("the declared set");
        assert_eq!(
            set.kinds.iter().map(String::as_str).collect::<Vec<_>>(),
            vec!["Reading", "Command", "Heartbeat"]
        );
        assert!(spec.message_set("Command").is_none(), "a kind is not a set");
    }

    #[test]
    fn a_message_set_is_held_to_its_own_shape() {
        // One kind is not a set: `message: <kind>` says the same thing without a `std::variant`.
        refused(
            &refusal(
                SUPERVISED_TRIAGE,
                r#""kinds": ["Reading", "Command", "Heartbeat"]"#,
                r#""kinds": ["Reading"]"#,
            ),
            "names 1 kind(s)",
        );
        // Two entries that normalise to one name are one kind written twice.
        refused(
            &refusal(
                SUPERVISED_TRIAGE,
                r#""Reading", "Command""#,
                r#""Reading", "reading""#,
            ),
            "twice",
        );
        // A set no actor names states an inbox nothing receives — invented, like an unwired unit.
        refused(
            &refusal(
                SUPERVISED_TRIAGE,
                r#""message": "supervision""#,
                r#""message": "Reading""#,
            ),
            "named by no actor's `message`",
        );
    }

    #[test]
    fn a_message_set_cannot_be_named_for_a_type_the_design_declares() {
        // A set becomes `messages::Command`, a `std::variant` — and `Command` is also a `struct`, the
        // kind. One name cannot be both, so the set is the thing to rename.
        refused(
            &refusal(
                SUPERVISED_TRIAGE,
                r#""id": "supervision""#,
                r#""id": "Command""#,
            ),
            "one name cannot be both",
        );
        // Two sets sharing an id would make every `message` that names it ambiguous.
        refused(
            &refusal(
                SUPERVISED_TRIAGE,
                r#""messages": ["#,
                r#""messages": [ { "id": "supervision", "kinds": ["Halt", "Resume"] },"#,
            ),
            "declared twice",
        );
    }

    /// A design that **states a message's shape**: the reading an actor receives, declared with the fields
    /// that cross the edge. Everything else is the smallest thing that validates, so each fault below is
    /// the one line it breaks.
    const DECLARED_READING: &str = r#"{
      "framework": "actors",
      "justification": "a reading whose shape the design states rather than leaving to the fill",
      "board": { "chip": "esp32s3", "bsp": "m5stack_core_s3" },
      "resources": [
        { "name": "sensor", "role": "sensing.particulate", "via": "library", "bus": "i2c" }
      ],
      "messages": [
        { "id": "Reading",
          "description": "One SPS30 sample, as the driver reported it.",
          "fields": [
            { "name": "pm_2_5", "type": "uint16", "description": "PM2.5 as a raw count" },
            { "name": "pm_10", "type": "uint16" },
            { "name": "temperature", "type": "float" }
          ] }
      ],
      "units": [
        { "id": "sensor", "kind": "component", "role": "driver", "source": "stub", "bus": "i2c",
          "provides": "a reading" },
        { "id": "air_quality", "kind": "actor", "message": "Reading", "uses": ["sensor"],
          "state": "the last reading" },
        { "id": "view", "kind": "actor", "message": "Reading" }
      ],
      "wiring": [ "air_quality -> view" ]
    }"#;

    #[test]
    fn a_declared_message_states_the_fields_that_cross_the_edge() {
        let spec = spec(DECLARED_READING);
        validate(&spec).expect("a declared type two actors receive validates");

        // The declaration is read off the spec as the design wrote it: the fields in order, each `type`
        // the design's own words, each sentence the person's.
        let declared = spec.message_decl("Reading").expect("the declared type");
        assert_eq!(
            declared.description.as_deref(),
            Some("One SPS30 sample, as the driver reported it.")
        );
        assert_eq!(
            declared
                .fields
                .iter()
                .map(|field| field.name.as_str())
                .collect::<Vec<_>>(),
            vec!["pm_2_5", "pm_10", "temperature"]
        );
        assert_eq!(declared.fields[0].r#type.as_deref(), Some("uint16"));
        assert_eq!(
            declared.fields[0].description.as_deref(),
            Some("PM2.5 as a raw count")
        );

        // A **type** is not a set: `message: Reading` means the bare type, so no `std::variant` of one
        // alternative is derived from it — and the sharing is what the block is for, one declaration named
        // by both actors.
        assert!(spec.message_set("Reading").is_none(), "a type is not a set");
        assert_eq!(
            spec.units
                .iter()
                .filter_map(|unit| unit.message.as_deref())
                .collect::<Vec<_>>(),
            vec!["Reading", "Reading"]
        );
    }

    #[test]
    fn a_declared_message_is_held_to_its_own_shape() {
        // A field's name becomes a member of the generated `struct`, so it has to be one name C++ takes —
        // and a bare identifier is the one thing about a field the schema can check.
        refused(
            &refusal(DECLARED_READING, r#""name": "pm_10""#, r#""name": "pm 10""#),
            "is not a name",
        );
        // Two fields that mean one member are one member written twice.
        refused(
            &refusal(
                DECLARED_READING,
                r#""name": "pm_10""#,
                r#""name": "pm_2_5""#,
            ),
            "twice",
        );
        // A declaration is a set or a type, never both: one id cannot be a `std::variant` and a `struct`.
        refused(
            &refusal(
                DECLARED_READING,
                r#""description": "One SPS30"#,
                r#""kinds": ["Tick", "Tock"], "description": "One SPS30"#,
            ),
            "both `kinds` and `fields`",
        );
        // A type nothing may be sent is invented, like a unit nobody wires: here the declared type is
        // renamed out from under both actors, whose `message` then names nothing the design states.
        refused(
            &refusal(
                DECLARED_READING,
                r#""id": "Reading","#,
                r#""id": "Sample","#,
            ),
            "declared and used by nothing",
        );
    }

    #[test]
    fn a_mixed_application_is_refused() {
        // An actor in a ramen application: the one thing "not yet" means.
        let problems = refusal(
            INSECT_TRAP,
            r#"{ "id": "esp_dl", "kind": "component""#,
            r#"{ "id": "watcher", "kind": "actor", "message": "Tick" },
        { "id": "esp_dl", "kind": "component""#,
        );
        refused(&problems, "one framework per application");
    }

    #[test]
    fn an_actor_without_a_message_is_refused() {
        let problems = refusal(PM25_METER, r#""message": "Reading", "#, "");
        refused(&problems, "is an actor with no message");
    }

    #[test]
    fn a_stage_with_no_ports_is_refused() {
        let problems = refusal(
            INSECT_TRAP,
            r#"{ "id": "preprocess", "kind": "stage", "pulls": "frames", "pushes": "tensors" }"#,
            r#"{ "id": "preprocess", "kind": "stage" }"#,
        );
        refused(&problems, "is a stage with no ports");
    }

    #[test]
    fn a_reference_to_nothing_is_refused() {
        let problems = refusal(
            PM25_METER,
            r#""air_quality -> view""#,
            r#""air_quality -> screen""#,
        );
        refused(&problems, "which is not a unit");
    }

    #[test]
    fn wiring_a_component_is_refused() {
        // The rule that keeps a component framework-agnostic: a driver is *used*, never wired.
        let problems = refusal(
            INSECT_TRAP,
            r#""classifier -> save_image""#,
            r#""classifier -> esp_dl""#,
        );
        refused(&problems, "which is a component");
    }

    #[test]
    fn a_dataflow_cycle_is_refused() {
        // A cycle in a *synchronous* dataflow is unbounded recursion on one stack, not a loop.
        let problems = refusal(
            INSECT_TRAP,
            r#""capture -> preprocess""#,
            r#""capture -> preprocess", "classifier -> capture""#,
        );
        refused(&problems, "the dataflow has a cycle");
    }

    /// **An actor cycle is a design, not a mistake.** `a_dataflow_cycle_is_refused` covers the `ramen`
    /// half; this is the other half, and it is what lets a legitimate mutual reference — a menu and the
    /// screen it drives — through `validate` rather than being refused as a DAG error. The framework
    /// resolves the pair by name through the registry, which only earns its place if the cycle is legal.
    #[test]
    fn an_actors_cycle_is_allowed() {
        let broken = PM25_METER.replace(
            r#""touch -> sampler""#,
            r#""touch -> sampler", "sampler -> touch""#,
        );
        assert_ne!(broken, PM25_METER, "the fixture has the edge to extend");
        validate(&spec(&broken)).expect("an actor cycle validates");
    }

    #[test]
    fn a_driver_without_a_bus_is_refused() {
        let problems = refusal(
            PM25_METER,
            r#""provides": "PM1/2.5/4/10 readings", "bus": "i2c""#,
            r#""provides": "PM1/2.5/4/10 readings""#,
        );
        refused(&problems, "is a driver with no bus");
    }

    #[test]
    fn a_library_with_a_bus_is_refused() {
        let problems = refusal(
            PM25_METER,
            r#""provides": "a rolling window" }"#,
            r#""provides": "a rolling window", "bus": "i2c" }"#,
        );
        refused(&problems, "is a library with a bus");
    }

    /// **A component's `type` is the class its header declares**, and it is stated rather than predicted.
    ///
    /// A unit that wraps a component holds a member of that class, and the class a header declares is not
    /// always the one its id predicts — `ble` declares `Peripheral`, and `type_name("ble")` would say
    /// `Ble`. So the design states it (`rolling_average::RollingAverage`), and the two refusals here are
    /// what keep it a fact a caller can write: it carries its namespace, and only a component states one.
    #[test]
    fn a_components_type_is_qualified_and_only_a_component_states_one() {
        // The example states it, and states it as a caller writes it.
        let stated = spec(PM25_METER);
        let component = stated
            .unit("rolling_average")
            .expect("the example names it");
        assert_eq!(
            component.type_name.as_deref(),
            Some("rolling_average::RollingAverage")
        );
        validate(&stated).expect("the worked example validates with the type stated");

        // A bare class name names nothing a caller outside the namespace can write.
        let problems = refusal(
            PM25_METER,
            r#""type": "rolling_average::RollingAverage""#,
            r#""type": "RollingAverage""#,
        );
        refused(&problems, "not a qualified class name");

        // An actor is written against the types its design gives it — its message, its ports — and one
        // that names a class for itself names a class nothing declares.
        let problems = refusal(
            PM25_METER,
            r#""state": "the rolling average""#,
            r#""state": "the rolling average", "type": "view::Lcd""#,
        );
        refused(&problems, "a type is a component's own");
    }

    #[test]
    fn a_component_carrying_composition_is_refused() {
        let problems = refusal(
            PM25_METER,
            r#""provides": "PM1/2.5/4/10 readings", "bus": "i2c""#,
            r#""provides": "PM1/2.5/4/10 readings", "bus": "i2c", "message": "Tick""#,
        );
        refused(&problems, "carrying composition");
    }

    #[test]
    fn an_invented_unit_nobody_uses_is_refused() {
        // Dropping the `uses` leaves `rolling_average` referenced by nothing at all.
        let problems = refusal(PM25_METER, r#""uses": ["rolling_average"], "#, "");
        refused(&problems, "referenced by no wiring edge");
    }

    #[test]
    fn a_published_component_is_a_managed_dependency() {
        // The insect trap's `esp_dl` is the canonical case: a component nobody here writes, that the
        // application depends on by its registry name.
        let spec = spec(INSECT_TRAP);
        validate(&spec).expect("the trap validates with a published component");
        let esp_dl = spec
            .units
            .iter()
            .find(|unit| unit.id == "esp_dl")
            .expect("esp_dl");
        assert_eq!(esp_dl.source, Some(UnitSource::Published));
        assert_eq!(esp_dl.registry.as_deref(), Some("espressif/esp-dl"));
        assert_eq!(esp_dl.role, Some(ComponentRole::Library));
        // A published library names no bus — nothing is written from it.
        assert!(esp_dl.bus.is_none());
    }

    #[test]
    fn a_published_component_with_no_registry_name_is_refused() {
        let problems = refusal(INSECT_TRAP, r#""registry": "espressif/esp-dl", "#, "");
        refused(&problems, "is published but names no registry component");
    }

    #[test]
    fn a_local_source_carrying_a_registry_name_is_refused() {
        // A registry name on `stub`/`existing` would promise a dependency that is not one.
        let problems = refusal(
            PM25_METER,
            r#""provides": "a rolling window" }"#,
            r#""provides": "a rolling window", "registry": "espressif/esp-sps30" }"#,
        );
        refused(
            &problems,
            "carries a registry name but its source is not `published`",
        );
    }

    #[test]
    fn a_published_driver_needs_no_bus() {
        // Nothing is written from a published component, so the design is not asked for its bus — the
        // rule that a *written* driver must state one is about the protocol the scaffold generates.
        let mut published_driver = spec(INSECT_TRAP);
        for unit in &mut published_driver.units {
            if unit.id == "esp_dl" {
                unit.role = Some(ComponentRole::Driver);
                unit.bus = None;
            }
        }
        // A driver is declared as a resource of its own name — and a `published` one counts: it names
        // the registry component rather than a bus, which is why a published driver needs none.
        published_driver.resources.push(Resource {
            name: "esp_dl".to_string(),
            roles: vec!["compute.ml".to_string()],
            via: Some(ResourceVia::Published),
            bus: String::new(),
            address: String::new(),
        });
        validate(&published_driver).expect("a published driver with no bus validates");

        // The same component written here does need one: the contrast is the whole point of the rule.
        for unit in &mut published_driver.units {
            if unit.id == "esp_dl" {
                unit.source = Some(UnitSource::Stub);
                unit.registry = None;
            }
        }
        let problems =
            validate(&published_driver).expect_err("a stub driver with no bus is refused");
        refused(&problems, "is a driver with no bus");
    }

    #[test]
    fn a_framework_the_tool_does_not_know_is_refused_not_guessed() {
        let err = parse_spec(&PM25_METER.replace(r#""actors""#, r#""espp""#))
            .expect_err("an unknown framework is a refusal");
        assert!(err.contains("did not parse"), "{err}");
    }

    #[test]
    fn a_fenced_answer_parses() {
        // Models fence their JSON; a fence is a habit, not a different answer.
        let fenced = format!("```json\n{}\n```", PM25_METER.trim());
        validate(&spec(&fenced)).expect("a fenced spec validates like a bare one");
    }

    #[test]
    fn the_marker_line_is_what_a_cmakefile_states() {
        assert_eq!(
            ApplicationFramework::Actors.marker_line(),
            "set(SPIRE_APPLICATION_FRAMEWORK actors)"
        );
        assert_eq!(
            ApplicationFramework::Ramen.marker_line(),
            "set(SPIRE_APPLICATION_FRAMEWORK ramen)"
        );
    }

    #[test]
    fn a_board_needs_a_chip_and_a_bsp_when_it_has_one() {
        use serde_json::json;
        // The chip decides the target, so it is refused when absent — a guess at it is a build that fails
        // on hardware. The BSP is **not** required: the catalogue has one on one board in ten, and an
        // empty one means Spire generates its own backend, which is an answer rather than a gap.
        assert!(board_from_json(&json!({})).is_err(), "no chip");
        assert!(
            board_from_json(&json!({ "chip": "", "bsp": "m5stack_core_s3" })).is_err(),
            "a BSP is not a chip"
        );

        let chip_only =
            board_from_json(&json!({ "chip": "esp32s3" })).expect("a board with no BSP is a board");
        assert_eq!(
            chip_only.bsp, "",
            "and leaving the key out is that, not a parse failure"
        );

        let board = board_from_json(&json!({ "chip": "esp32s3", "bsp": "m5stack_core_s3" }))
            .expect("a chip and a BSP are enough");
        assert_eq!(board.bsp, "m5stack_core_s3");
        assert_eq!(board.hal, "", "a board abstraction is genuinely optional");

        let with_hal = board_from_json(&json!({
            "chip": "esp32s3", "bsp": "m5stack_core_s3", "hal": "m5unified"
        }))
        .expect("and naming one is fine");
        assert_eq!(with_hal.hal, "m5unified");
    }

    #[test]
    fn a_board_names_which_board_and_its_id_is_a_catalogue_name() {
        use serde_json::json;

        // **Which board**, beside the silicon: two boards of one family share a chip *and* a BSP (both
        // ESP32-P4 boards here declare `waveshare/esp32_p4_platform`), so `chip`/`bsp` alone name no
        // board — and the resources are resolved against the board, not against the silicon.
        let board = board_from_json(&json!({
            "board": "waveshare-esp32-p4-wifi6", "chip": "esp32p4", "bsp": "waveshare/esp32_p4_platform"
        }))
        .expect("a catalogue id is a board");
        assert_eq!(board.board, "waveshare-esp32-p4-wifi6");

        // Absent is absent rather than a parse failure: a record written before the field existed
        // still opens, and a spec with no resources depends on no wiring.
        let old = board_from_json(&json!({ "chip": "esp32s3", "bsp": "m5stack_core_s3" }))
            .expect("an older board object parses");
        assert_eq!(old.board, "");

        // And it is a **catalogue id**, so a name no `boards/<id>.yaml` could have is refused — a
        // space or a slash there is a board that cannot be found.
        for id in ["waveshare esp32", "boards/p4", ""] {
            let refused = board_from_json(&json!({
                "board": id, "chip": "esp32p4", "bsp": ""
            }));
            if id.is_empty() {
                assert!(refused.is_ok(), "an empty id is an absent one: {refused:?}");
            } else {
                let refused = refused.expect_err("a space or a slash is not an id");
                assert!(refused.contains("is not a board id"), "{refused}");
            }
        }
    }

    #[test]
    fn a_board_whose_names_are_not_names_is_refused() {
        use serde_json::json;

        // **The names are carried verbatim**: the chip routes the build, and the BSP becomes a
        // dependency *key* in the application's `main/idf_component.yml`. A trailing comma typed into the
        // board form is a manifest the component manager cannot resolve — a build that fails *before the
        // compiler*, which is how a live run's invented component APIs went unreported: the repair turn
        // was handed output with no `error:` line and answered, correctly and uselessly, that there was
        // nothing to repair.
        for (chip, bsp) in [
            ("esp32s3", "espressif/m5stack_core_s3,"),
            ("esp32s3", "m5stack core s3"),
            ("esp32s3", "m5stack/"),
            ("esp32s3", "/cores3"),
            ("esp32s3", "a/b/c"),
            ("esp32s3,", "espressif/m5stack_core_s3"),
        ] {
            let refused = board_from_json(&json!({ "chip": chip, "bsp": bsp }))
                .expect_err("a comma, a space or a stray slash is not a name");
            assert!(
                refused.contains("is not a component name")
                    || refused.contains("is not a chip name"),
                "{chip} / {bsp}: {refused}"
            );
        }

        // Both spellings of a real board are legitimate — the name its SDK writes, and the registry's —
        // so neither is refused. Refusing either would refuse a board.
        for bsp in ["m5stack_core_s3", "espressif/m5stack_core_s3"] {
            assert!(
                board_from_json(&json!({ "chip": "esp32s3", "bsp": bsp })).is_ok(),
                "{bsp} is a board"
            );
        }
        // And a well-formed name for a board that does not exist still passes: shape is not existence,
        // which is what a picker over the board catalogue would be for.
        assert!(board_from_json(&json!({ "chip": "esp32s3", "bsp": "m5stack/cores3" })).is_ok());
    }

    /// The build facts a design states for its own silicon: `KEY=VALUE` lines the generator copies
    /// into `sdkconfig.defaults`. One that is not a single setting is refused here, because written
    /// verbatim it would be a second, unintended symbol in a file `idf.py` reads.
    #[test]
    fn a_board_states_its_sdkconfig_as_one_setting_per_line() {
        use serde_json::json;

        // Absent is the ordinary design: nothing beyond `CONFIG_IDF_TARGET`.
        let plain = board_from_json(&json!({ "chip": "esp32p4" })).expect("a chip is a board");
        assert!(plain.sdkconfig.is_empty(), "no statement is no lines");

        let stated = board_from_json(&json!({
            "chip": "esp32p4",
            "sdkconfig": ["CONFIG_ESP32P4_SELECTS_REV_LESS_V3=y", "CONFIG_ESP32P4_REV_MIN_100=y"]
        }))
        .expect("two settings are a statement");
        assert_eq!(stated.sdkconfig.len(), 2);

        // What is refused: no `=`, an empty value, a key that is not a symbol, a control character
        // (which would end the line early and start a second setting), and the empty line.
        for line in [
            "CONFIG_ESP32P4_REV_MIN_100",
            "CONFIG_ESP32P4_REV_MIN_100=",
            "CONFIG-ESP32P4=y",
            "CONFIG_X=y\nCONFIG_Y=n",
            "",
        ] {
            let refused = board_from_json(&json!({ "chip": "esp32p4", "sdkconfig": [line] }))
                .expect_err("that is not one setting");
            assert!(
                refused.contains("is not a Kconfig setting"),
                "{line:?}: {refused}"
            );
        }
    }

    #[test]
    fn a_framework_name_is_pinned_or_refused_by_name() {
        assert_eq!(
            framework_from_name("actors"),
            Ok(ApplicationFramework::Actors)
        );
        assert_eq!(
            framework_from_name("ramen"),
            Ok(ApplicationFramework::Ramen)
        );

        // Not guessed at, and not silently defaulted: the name comes back in the refusal, because the
        // caller has to be able to see what it asked for.
        let err = framework_from_name("espp").expect_err("an unknown framework is a refusal");
        assert!(err.contains("espp"), "{err}");
        assert!(
            err.contains("actors, ramen"),
            "and it says what it does know: {err}"
        );
    }

    #[test]
    fn a_framework_is_read_back_from_the_application_that_states_it() {
        let stated = format!(
            "cmake_minimum_required(VERSION 3.16)\n{}\nproject(demo)\n",
            ApplicationFramework::Actors.marker_line()
        );
        assert_eq!(
            declared_framework(&stated),
            Ok(Some(ApplicationFramework::Actors))
        );

        // An application that says nothing is ordinary, not an error.
        assert_eq!(declared_framework("project(demo)\n"), Ok(None));

        // A *comment* is a note to a reader, not a choice — otherwise a comment would be load-bearing.
        assert_eq!(
            declared_framework("# set(SPIRE_APPLICATION_FRAMEWORK actors)\nproject(demo)\n"),
            Ok(None)
        );

        // A value this does not know is a wrong fact, said by the application's own file: refused by
        // name, so nobody silently runs a composition the file did not choose.
        let err = declared_framework("set(SPIRE_APPLICATION_FRAMEWORK espp)\n")
            .expect_err("an unknown framework is a refusal");
        assert!(err.contains("espp"), "{err}");
    }

    #[test]
    fn a_unit_declared_twice_is_refused() {
        // An id is what the wiring, `uses` and `sends_to` refer *by*, so two units
        // sharing one makes every one of those ambiguous — and `unit(id)` would answer with the first,
        // reading as though the second did not exist.
        let doubled = PM25_METER.replace(
            r#"{ "id": "view", "kind": "actor""#,
            r#"{ "id": "power", "kind": "actor", "message": "Tick" },
        { "id": "view", "kind": "actor""#,
        );
        let problems = validate(&spec(&doubled)).expect_err("refused");
        refused(&problems, "is declared twice");
    }

    #[test]
    fn a_design_is_reconciled_with_the_library_it_belongs_to() {
        let app_one = spec(PM25_METER);

        // An empty library: the two stubs are asked for, and `rolling_average` — which the design says
        // the library *has* — is a disagreement rather than a silent addition. Nothing composing
        // appears: an actor is written into `main/`, not into the library.
        let empty = |_name: &str| false;
        let plan = component_plan(&app_one, empty);
        assert_eq!(
            plan.add
                .iter()
                .map(|stub| (stub.name.as_str(), stub.role, stub.bus.as_deref()))
                .collect::<Vec<_>>(),
            vec![
                ("sps30", ComponentRole::Driver, Some("i2c")),
                ("sht20", ComponentRole::Driver, Some("i2c")),
            ]
        );
        assert_eq!(plan.problems.len(), 1);
        assert!(
            plan.problems[0].contains("already has 'rolling_average' and it does not"),
            "{:?}",
            plan.problems
        );

        // A design that asks for a **library** component to be written names no bus, and gets one
        // entry with no bus at all — the difference the kind makes.
        let mut writing_the_library = app_one.clone();
        for unit in &mut writing_the_library.units {
            if unit.id == "rolling_average" {
                unit.source = Some(UnitSource::Stub);
            }
        }
        let plan = component_plan(&writing_the_library, empty);
        assert_eq!(
            plan.add
                .iter()
                .map(|stub| (stub.name.as_str(), stub.role, stub.bus.as_deref()))
                .collect::<Vec<_>>(),
            vec![
                ("sps30", ComponentRole::Driver, Some("i2c")),
                ("sht20", ComponentRole::Driver, Some("i2c")),
                ("rolling_average", ComponentRole::Library, None),
            ]
        );
        assert!(plan.problems.is_empty());

        // Everything already there: nothing to do and nothing to disagree about, which is what makes
        // applying a design twice safe.
        let complete = |_name: &str| true;
        let plan = component_plan(&app_one, complete);
        assert!(plan.add.is_empty() && plan.problems.is_empty());
        assert_eq!(plan.present, vec!["sps30", "sht20", "rolling_average"]);
        // The two the design calls stubs are in the library, so the *word* is out of date — said as a
        // notice rather than a problem, because it is also the ordinary state of a design whose stubs
        // an earlier round wrote. `rolling_average` already says `existing`, so there is nothing to say.
        assert_eq!(plan.notices.len(), 2, "{plan:?}");
        assert!(
            plan.notices[0].contains("'sps30'") && plan.notices[1].contains("'sht20'"),
            "{:?}",
            plan.notices
        );
    }

    /// **A component the library already carries is `existing`, whatever the design says** — the rule
    /// that keeps one stale word from dropping a device's wiring.
    ///
    /// The failure this is written against is not cosmetic. `idf_projects::unit_devices` writes a
    /// unit's device handle only for a component whose `source` is `existing`, so a design that calls a
    /// component the library carries a `stub` scaffolds an application that compiles against a
    /// constructor nothing calls: the SEN66 run's `storage` actor had no SD card at all.
    #[test]
    fn a_stub_the_library_carries_is_set_to_existing() {
        let mut design = spec(PM25_METER);

        // The library carries `sps30` and nothing else.
        let has_sps30 = |name: &str| name == "sps30";
        let corrected = reconcile_sources(&mut design, has_sps30);
        assert_eq!(
            corrected,
            vec![SourceCorrection {
                id: "sps30".to_string(),
                stated: Some(UnitSource::Stub),
            }]
        );
        assert_eq!(
            design.units[0].source,
            Some(UnitSource::Existing),
            "the design's claim is a claim about the library, and the library answered"
        );
        // `sht20` is a stub the library does not have: the design is right about it, and it stays one.
        assert_eq!(design.units[1].source, Some(UnitSource::Stub));
        // `rolling_average` already says `existing`: nothing was claimed and nothing was corrected.
        assert_eq!(design.units[2].source, Some(UnitSource::Existing));

        // Idempotent, which is what lets it run on every read of a design rather than once.
        assert!(reconcile_sources(&mut design, has_sps30).is_empty());

        // The sentence names the component, the claim it made and the one to write instead — a
        // report that only said "something was corrected" is one a person cannot act on.
        let sentence = SourceCorrection {
            id: "sd_card".to_string(),
            stated: Some(UnitSource::Stub),
        }
        .sentence();
        assert!(
            sentence.contains("`sd_card`")
                && sentence.contains("`existing`")
                && sentence.contains("`stub`"),
            "{sentence}"
        );
        // Said in words a person who does not know the vocabulary can act on: what the design said,
        // the word to change, and why leaving it matters.
        assert!(
            sentence.contains("Change its `source` to `existing`")
                && sentence.contains("never connected"),
            "{sentence}"
        );
    }

    /// **A wrapped component's class comes from the library's own header**, and this is the rule that puts
    /// it into the design.
    ///
    /// A composed design states `uses: [rolling_average]` and nothing else; the actor's header has to hold
    /// the component as a member, so the class has to be named — and the one honest source is the library's
    /// file (`idf_projects::qualified_types`), never the id, which predicts `Ble` for a header that declares
    /// `Peripheral`. Four rules, each a fact about the design rather than a preference:
    ///
    /// * only a **held** library component is settled — a driver arrives as a `BusHandle`, and a component
    ///   nothing uses is not a member anywhere;
    /// * a type the design **does** state is left alone: a person who wrote a class name has a reason;
    /// * a component the library does not name stays unstated, so the header says why instead of holding a
    ///   member nothing declares;
    /// * it is **idempotent**, which is what lets it run on every read of a design rather than once.
    #[test]
    fn a_wrapped_components_type_comes_from_the_library() {
        let mut design = spec(PM25_METER);
        // A composed design: the model named the component, not its class.
        for unit in &mut design.units {
            unit.type_name = None;
        }

        let settled = reconcile_types(&mut design, |name| {
            (name == "rolling_average").then(|| "rolling_average::RollingAverage".to_string())
        });
        assert_eq!(
            settled,
            vec![TypeSettlement {
                id: "rolling_average".to_string(),
                type_name: "rolling_average::RollingAverage".to_string(),
            }],
            "the one component an actor holds, and nothing else"
        );
        let by_id = |design: &ApplicationSpec, id: &str| {
            design
                .units
                .iter()
                .find(|unit| unit.id == id)
                .unwrap()
                .type_name
                .clone()
        };
        assert_eq!(
            by_id(&design, "rolling_average").as_deref(),
            Some("rolling_average::RollingAverage")
        );
        // A driver is not held this way, so its class is not settled here even when the library has one.
        assert_eq!(by_id(&design, "sps30"), None);
        // …and a component whose type the design states keeps the design's word.
        let mut stated = spec(PM25_METER);
        stated.units[2].type_name = Some("bespoke::Average".to_string());
        let settled = reconcile_types(&mut stated, |_| Some("library::Other".to_string()));
        assert!(settled.is_empty(), "{settled:?}");
        assert_eq!(
            by_id(&stated, "rolling_average").as_deref(),
            Some("bespoke::Average")
        );

        // A component nobody uses is not a member anywhere, so its type is not the scaffold's business.
        let mut unused = spec(PM25_METER);
        for unit in &mut unused.units {
            if unit.id == "air_quality" {
                unit.uses.clear();
            }
        }
        for unit in &mut unused.units {
            unit.type_name = None;
        }
        assert!(reconcile_types(&mut unused, |_| Some(
            "rolling_average::RollingAverage".to_string()
        ))
        .is_empty());

        // Idempotent: the second run has nothing left to settle.
        assert!(reconcile_types(&mut design, |_| Some(
            "rolling_average::RollingAverage".to_string()
        ))
        .is_empty());

        // The sentence is the report: the component, the class the library declares, the line to add.
        let sentence = TypeSettlement {
            id: "rolling_average".to_string(),
            type_name: "rolling_average::RollingAverage".to_string(),
        }
        .sentence();
        assert!(
            sentence.contains("`rolling_average`")
                && sentence.contains("`rolling_average.hpp`")
                && sentence.contains("`type: rolling_average::RollingAverage`"),
            "{sentence}"
        );
    }

    /// **Only a claim about this library is corrected**: a resource reached another way says nothing
    /// about it, and a managed dependency is not a component of it at all.
    #[test]
    fn a_source_is_only_corrected_against_the_library_the_design_reaches() {
        // `via: board` — the board's own support code reaches the part, so no component of the library
        // is what the design named, whatever a directory of that name happens to hold.
        let mut board_part = spec(PM25_METER);
        for resource in &mut board_part.resources {
            if resource.name == "sps30" {
                resource.via = Some(ResourceVia::Board);
            }
        }
        let corrected = reconcile_sources(&mut board_part, |_| true);
        assert!(
            corrected.iter().all(|entry| entry.id != "sps30"),
            "a part of the board is not a component of the library: {corrected:?}"
        );
        assert_eq!(board_part.units[0].source, Some(UnitSource::Stub));
        // The *other* stub is still `via: library` and still contradicted, which is what makes the
        // assertion above about `sps30` and not about the whole design.
        assert!(
            corrected.iter().any(|entry| entry.id == "sht20"),
            "{corrected:?}"
        );

        // `published` — a managed dependency. The library having a directory by that name is a
        // *conflict* `component_plan` reports; rewriting the `source` would turn a dependency into a
        // local component, which is a different application.
        let mut published = spec(INSECT_TRAP);
        assert!(reconcile_sources(&mut published, |_| true).is_empty());

        // An unstated source is the same claim as `stub` — a component nobody asked to be written is
        // exactly what this rule is about — and it is reported as unstated rather than as a stub, so
        // the person is told what their design actually said.
        let mut unstated = spec(PM25_METER);
        unstated.units[0].source = None;
        let corrected = reconcile_sources(&mut unstated, |name| name == "sps30");
        assert_eq!(
            corrected,
            vec![SourceCorrection {
                id: "sps30".to_string(),
                stated: None,
            }]
        );
        assert_eq!(unstated.units[0].source, Some(UnitSource::Existing));
    }

    #[test]
    fn a_published_component_is_a_plan_of_its_own() {
        // `published` is neither written into the library nor reported as "the library has it": it is a
        // managed dependency, and the plan carries the registry name so the scaffold can declare it.
        let trap = spec(INSECT_TRAP);
        let empty = |_name: &str| false;
        let plan = component_plan(&trap, empty);
        assert_eq!(
            plan.published
                .iter()
                .map(|dep| (dep.name.as_str(), dep.registry.as_str()))
                .collect::<Vec<_>>(),
            vec![("esp_dl", "espressif/esp-dl")]
        );
        assert!(
            plan.add.is_empty(),
            "a video/AI pipeline writes no component of its own: {:?}",
            plan.add
        );
        // The only unit is the published one, so there is nothing to disagree about either.
        assert!(
            plan.problems.is_empty(),
            "nothing disagrees: {:?}",
            plan.problems
        );

        // And when the library *does* have a component by that name, it is a conflict rather than a
        // dependency: a managed component and a local one cannot share one name.
        let collides = |name: &str| name == "esp_dl";
        let plan = component_plan(&trap, collides);
        assert!(plan.published.is_empty(), "{plan:?}");
        assert!(plan
            .problems
            .iter()
            .any(|problem| problem.contains("also has a component by that name")));
    }

    /// A fake LLM service: canned answers in order (the last one repeats), and the prompts it was
    /// asked.
    ///
    /// Not a mock of the transport — it is the closed `call` the brief is written against,
    /// which is what the injection is for: the repair path is tested by *answering badly once*, not by
    /// pretending to be an HTTP client.
    #[derive(Clone)]
    struct FakeLlm {
        answers: Arc<Mutex<VecDeque<Result<String, String>>>>,
        prompts: Arc<Mutex<Vec<String>>>,
    }

    impl FakeLlm {
        fn new(answers: Vec<Result<String, String>>) -> Self {
            Self {
                answers: Arc::new(Mutex::new(answers.into())),
                prompts: Arc::new(Mutex::new(Vec::new())),
            }
        }

        fn prompts(&self) -> Vec<String> {
            self.prompts.lock().unwrap().clone()
        }

        async fn call(&self, prompt: String) -> Result<String, String> {
            self.prompts.lock().unwrap().push(prompt);
            let mut answers = self.answers.lock().unwrap();
            if answers.len() > 1 {
                answers.pop_front().unwrap()
            } else {
                answers
                    .front()
                    .cloned()
                    .unwrap_or_else(|| Err("the fake LLM has no answer left".into()))
            }
        }
    }

    // --- the design brief: a description read before a board is chosen -----------------------------

    /// One run of the brief phase against a fake LLM, over the PM2.5 meter's description.
    fn brief_with(llm: &FakeLlm) -> Result<DesignBrief, String> {
        let llm = llm.clone();
        tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(brief_application(
                "a PM2.5 meter with a touch screen",
                move |prompt| {
                    let llm = llm.clone();
                    async move { llm.call(prompt).await }
                },
            ))
    }

    #[test]
    fn a_valid_brief_is_read_without_repair() {
        let llm = FakeLlm::new(vec![Ok(PM25_BRIEF.to_string())]);
        let brief = brief_with(&llm).expect("a valid answer is the brief");

        assert_eq!(brief.framework, Some(ApplicationFramework::Actors));
        // The capabilities are the point: board-agnostic paths the vocabulary knows.
        assert!(brief.requires.contains(&"sensing.particulate".to_string()));
        assert_eq!(llm.prompts().len(), 1, "one round trip, no repair");

        // The reading: all six points, once each, and the one the description left open decided rather
        // than asked.
        assert_eq!(brief.points.len(), BRIEF_POINTS.len());
        for point in BRIEF_POINTS {
            assert!(
                brief.points.iter().any(|read| read.point == point.id),
                "the brief reads `{}`",
                point.id
            );
        }
        let decided: Vec<&str> = brief
            .points
            .iter()
            .filter(|read| !read.decided.is_empty())
            .map(|read| read.point.as_str())
            .collect();
        assert_eq!(
            decided,
            vec!["missing"],
            "the description said everything but what happens when something is missing, and that one is \
             decided rather than asked"
        );
        assert!(
            brief.forks.is_empty(),
            "and nothing here needs the person to pick"
        );
    }

    /// The other half of the shape: a description that leaves one real decision open comes back with a
    /// **fork** whose alternatives carry the capabilities they would add — and it is a valid brief as it
    /// stands, because a fork is an answer rather than a failure to answer.
    #[test]
    fn a_brief_with_a_fork_is_read_without_repair() {
        let llm = FakeLlm::new(vec![Ok(LOGGER_BRIEF.to_string())]);
        let brief = brief_with(&llm).expect("a valid answer is the brief");
        assert_eq!(llm.prompts().len(), 1, "one round trip, no repair");

        assert_eq!(
            brief.forks.len(),
            1,
            "one decision, and it is a pick: {brief:?}"
        );
        let fork = &brief.forks[0];
        assert_eq!(fork.point, "purpose");
        assert_eq!(fork.choices.len(), 2, "two named alternatives: {fork:?}");
        assert_eq!(
            fork.choices[0].requires,
            vec!["storage.sd".to_string()],
            "and each carries the capability it would add"
        );
        assert_eq!(fork.choices[1].requires, vec!["radio.wifi".to_string()]);

        // The reading is complete as well: six points, the two open ones decided rather than asked.
        assert_eq!(brief.points.len(), BRIEF_POINTS.len());
        assert_eq!(
            brief
                .points
                .iter()
                .filter(|read| !read.decided.is_empty())
                .count(),
            2,
            "the model decided what it could and left only the real either/or standing: {brief:?}"
        );
    }

    #[test]
    fn the_brief_request_asks_for_a_brief_and_not_a_board() {
        // The whole reason the brief exists: it decides *what the application has to do* and nothing
        // about the hardware. A prompt that named a board would move the board step onto step one.
        let request = brief_request("a PM2.5 meter with a touch screen");
        for question in [
            "what it does",
            "what it **senses**",
            "what it **acts on**",
            "what it **reacts to over time**",
            "**timing**",
            "when something is missing",
        ] {
            assert!(
                request.contains(question),
                "the brief request carries the six questions: missing {question}"
            );
        }
        assert!(
            request.contains("Do **not** name a board"),
            "and says the board is not the brief's to decide"
        );
        assert!(
            request.contains("capabilit"),
            "and names what `requires` is: capability paths"
        );
        // The six points are the code's list, not the model's invention: the request names each id,
        // because the id is what a `points` entry is keyed by and what `validate_brief` checks.
        for point in BRIEF_POINTS {
            assert!(
                request.contains(&format!("`{}`", point.id)),
                "the brief request names the point `{}`",
                point.id
            );
        }
    }

    #[test]
    fn the_brief_request_never_asks_for_a_hardware_fact() {
        // The failure this rule exists for: given a description that names a part but no address, the
        // model asked the person for the I²C address. That answer comes from the board and
        // device-facts stores at a later step, so the brief is told, in as many words, not to ask.
        let request = brief_request("a PM2.5 meter with a touch screen");
        assert!(
            request.contains("never ask the person for an I²C address"),
            "the brief request refuses to ask for an address:\n{request}"
        );
        assert!(
            request.contains("a device is named rather than addressed"),
            "and says why: a device is named, not addressed:\n{request}"
        );
        assert!(
            request.contains("hardware fact"),
            "and names the class: a hardware fact is never a fork:\n{request}"
        );
    }

    #[test]
    fn the_brief_request_never_asks_for_an_appearance() {
        // The next failure after the hardware one, and the same shape: given a description that names a
        // screen, the model asked the person how the UI should look and which icons to use. A look is
        // the model's to propose, not a requirement to extract, so the brief is told to decide it.
        let request = brief_request("a PM2.5 meter with a touch screen");
        assert!(
            request.contains("never about appearance"),
            "the brief request names appearance as never a fork:\n{request}"
        );
        assert!(
            request.contains("yours to propose"),
            "and says the look is the model's to propose:\n{request}"
        );
        for requirement in ["how many screens", "never a fork"] {
            assert!(
                request.contains(requirement),
                "and keeps the display's function the model's to decide, and appearance out of \
                 `forks`: missing {requirement:?}:\n{request}"
            );
        }
    }

    #[test]
    fn the_brief_request_names_the_vocabulary_exactly() {
        // The failure this fixes: a model asked only for "capabilities" guessed `storage.sdcard` and
        // `time.rtc` when the vocabulary spells them `storage.sd` and `timekeeping.rtc`. Naming the exact
        // paths is what lets a brief pick one instead of paraphrasing it.
        let request = brief_request("a data logger on an SD card with a real-time clock");
        for path in ["storage.sd", "timekeeping.rtc", "sensing.temperature"] {
            assert!(
                request.contains(path),
                "the brief request names the vocabulary, including {path}:\n{request}"
            );
        }
        assert!(
            request.contains("## The capability vocabulary"),
            "and calls it out as the list to choose from:\n{request}"
        );
    }

    #[test]
    fn the_brief_request_asks_for_a_reading_and_not_an_interview() {
        // The failure this fixes, measured live: told to *report* gaps, the model asked 0, then 1, then 3,
        // then 6, then 10 questions about one unchanged description — a count nobody can reproduce,
        // because "how much did this leave open" is a judgement and not a fact. The request no longer asks
        // for that judgement: it asks for **a reading of all six points**, with a decision wherever the
        // description is silent, so the person edits the decision instead of answering the question.
        let request = brief_request("a PM2.5 meter with a touch screen");
        for phrase in [
            "answer every one",
            "a brief is a reading, not an interview",
            "Never hand the person a question",
            "You draft; they edit your",
            "decide the point",
        ] {
            assert!(
                request.contains(phrase),
                "the brief request asks for a reading, missing {phrase:?}:\n{request}"
            );
        }

        // And the one question that survives is bounded and countable, from the same constant
        // `validate_brief` checks: a fork is a pick between named alternatives that carry what they add.
        let ceiling = format!("At most {BRIEF_FORK_CEILING}");
        assert!(
            request.contains(&ceiling),
            "the brief request states the fork ceiling as a number ({ceiling}):\n{request}"
        );
        for phrase in ["pick, not a question", "never a fork", "carries the"] {
            assert!(
                request.contains(phrase),
                "and says what a fork is and is not, missing {phrase:?}:\n{request}"
            );
        }

        // Nothing in the request offers the old shape: no `gaps` key, and so no count for a person to
        // read as a score.
        assert!(
            !request.contains("\"gaps\""),
            "the request no longer offers `gaps` as a field:\n{request}"
        );
    }

    #[test]
    fn the_forks_a_brief_may_hand_back_are_capped() {
        // A fork is the one question left in a brief, so it keeps to the request's own number, from the
        // same constant: a brief handing back five has not read the text, it has interviewed the person.
        let fork = |n: usize| BriefFork {
            point: "purpose".to_string(),
            question: format!("decision {n}"),
            choices: vec![
                BriefChoice {
                    label: "one".to_string(),
                    suggests: vec![format!("unit_{n}_one")],
                    ..BriefChoice::default()
                },
                BriefChoice {
                    label: "the other".to_string(),
                    suggests: vec![format!("unit_{n}_other")],
                    ..BriefChoice::default()
                },
            ],
        };
        let over: Vec<BriefFork> = (1..=BRIEF_FORK_CEILING + 1).map(fork).collect();
        let problems = validate_brief(&DesignBrief {
            forks: over,
            ..DesignBrief::default()
        })
        .expect_err("more forks than the ceiling allows");
        assert_eq!(problems.len(), 1, "one problem, named once: {problems:?}");
        assert!(
            problems[0].contains(&format!("has {} entries", BRIEF_FORK_CEILING + 1)),
            "the problem says how many came back: {:?}",
            problems[0]
        );
        assert!(
            problems[0].contains(&format!("at most {BRIEF_FORK_CEILING}")),
            "and what the ceiling is: {:?}",
            problems[0]
        );

        // At the ceiling is fine.
        let at: Vec<BriefFork> = (1..=BRIEF_FORK_CEILING).map(fork).collect();
        assert!(
            validate_brief(&DesignBrief {
                forks: at,
                ..DesignBrief::default()
            })
            .is_ok(),
            "a fork per real decision is allowed"
        );
    }

    #[test]
    fn a_brief_that_asks_too_much_is_repaired_into_a_reading() {
        // What the repair is *for*: the person never sees the brief that asked three questions, and the
        // questions are not silently dropped either — the model is told what a fork is for and asked
        // again, so what reaches the screen is the model's own reading with the one decision it could not
        // settle on its own.
        let interviewing = r#"
        {
          "summary": "a temperature logger",
          "requires": ["sensing.temperature"],
          "forks": [
            { "point": "purpose", "question": "SD card or WiFi?", "choices": [
                { "label": "SD card", "requires": ["storage.sd"] },
                { "label": "WiFi", "requires": ["radio.wifi"] } ] },
            { "point": "senses", "question": "how often?", "choices": [
                { "label": "every minute", "suggests": ["fast_sampler"] },
                { "label": "every hour", "suggests": ["slow_sampler"] } ] },
            { "point": "acts_on", "question": "LED or buzzer?", "choices": [
                { "label": "LED", "suggests": ["led"] },
                { "label": "buzzer", "suggests": ["buzzer"] } ] }
          ]
        }
        "#;
        let llm = FakeLlm::new(vec![
            Ok(interviewing.to_string()),
            Ok(LOGGER_BRIEF.to_string()),
        ]);
        let brief = brief_with(&llm).expect("the repaired answer is the brief");

        let prompts = llm.prompts();
        assert_eq!(prompts.len(), 2, "the answer was repaired once");
        assert!(
            prompts[1].contains("`forks` has 3 entries"),
            "the repair turn names the count:\n{}",
            prompts[1]
        );
        assert!(
            prompts[1].contains("a fork is kept for a decision that changes"),
            "and says what a fork is for, so the model decides the rest:\n{}",
            prompts[1]
        );
        assert_eq!(
            brief.forks.len(),
            1,
            "the person is handed the repaired brief, not three choices: {:?}",
            brief.forks
        );
    }

    #[test]
    fn a_brief_that_names_a_point_nobody_knows_is_a_problem() {
        // The ids are the code's, not the model's. An invented one (`purpose2`) is a reading no row on
        // screen can show, and a repeated one is two answers to one point with nothing to say which the
        // design used — both invisible to the person looking at the card, which is why both are checked.
        let read = |point: &str| BriefPointRead {
            point: point.to_string(),
            said: format!("what the description says about {point}"),
            ..BriefPointRead::default()
        };
        let problems = validate_brief(&DesignBrief {
            points: vec![read("purpose2")],
            ..DesignBrief::default()
        })
        .expect_err("an id nobody knows");
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("purpose2"), "{:?}", problems[0]);
        assert!(
            problems[0].contains("`missing`"),
            "the refusal names the six ids rather than only refusing: {:?}",
            problems[0]
        );

        let problems = validate_brief(&DesignBrief {
            points: vec![read("timing"), read("timing")],
            ..DesignBrief::default()
        })
        .expect_err("one point read twice");
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("twice"), "{:?}", problems[0]);

        // A point listed with nothing read and nothing decided is a point claimed, not read.
        let problems = validate_brief(&DesignBrief {
            points: vec![BriefPointRead {
                point: "senses".to_string(),
                ..BriefPointRead::default()
            }],
            ..DesignBrief::default()
        })
        .expect_err("a blank reading");
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(
            problems[0].contains("has read nothing"),
            "{:?}",
            problems[0]
        );

        // The six, read, are fine.
        let all: Vec<BriefPointRead> = BRIEF_POINTS.iter().map(|point| read(point.id)).collect();
        assert!(
            validate_brief(&DesignBrief {
                points: all,
                ..DesignBrief::default()
            })
            .is_ok(),
            "six points, once each"
        );

        // A point the model left out is **not** a problem: it is a blank row under a label the person can
        // read, and a check a person can perform by looking is not the code's to perform.
        assert!(
            validate_brief(&DesignBrief {
                points: vec![read("purpose")],
                ..DesignBrief::default()
            })
            .is_ok(),
            "an unread point is visible on screen, not a dead step"
        );
    }

    #[test]
    fn a_fork_that_offers_one_answer_or_two_identical_ones_is_a_problem() {
        // A fork is answerable because its alternatives bring different things. One choice is not a
        // choice, and two choices that add the same capabilities change nothing whichever is picked —
        // both are forks that would sit on screen as a decision with no decision in it.
        let one = BriefFork {
            point: "purpose".to_string(),
            question: "where do the readings go?".to_string(),
            choices: vec![BriefChoice {
                label: "SD card".to_string(),
                requires: vec!["storage.sd".to_string()],
                ..BriefChoice::default()
            }],
        };
        let problems = validate_brief(&DesignBrief {
            forks: vec![one],
            ..DesignBrief::default()
        })
        .expect_err("one choice is not a choice");
        assert_eq!(
            problems.len(),
            2,
            "no second alternative, and nothing for it to differ from: {problems:?}"
        );
        assert!(
            problems.iter().any(|p| p.contains("at least two")),
            "{problems:?}"
        );
        assert!(
            problems.iter().any(|p| p.contains("same capabilities")),
            "{problems:?}"
        );

        let identical = BriefFork {
            point: "purpose".to_string(),
            question: "where do the readings go?".to_string(),
            choices: vec![
                BriefChoice {
                    label: "SD card".to_string(),
                    requires: vec!["storage.sd".to_string()],
                    suggests: vec!["logger".to_string()],
                },
                BriefChoice {
                    label: "on the card".to_string(),
                    requires: vec!["storage.sd".to_string()],
                    suggests: vec!["logger".to_string()],
                },
            ],
        };
        let problems = validate_brief(&DesignBrief {
            forks: vec![identical.clone()],
            ..DesignBrief::default()
        })
        .expect_err("two answers that change nothing");
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("change nothing"), "{:?}", problems[0]);

        // A capability a choice names is checked exactly as the brief's own are: a misspelling inside a
        // fork is the same mistake, and it is just as invisible on a button.
        let spelled_wrong = BriefFork {
            choices: vec![
                BriefChoice {
                    label: "SD card".to_string(),
                    requires: vec!["storage.sdcard".to_string()],
                    ..BriefChoice::default()
                },
                BriefChoice {
                    label: "WiFi".to_string(),
                    requires: vec!["radio.wifi".to_string()],
                    ..BriefChoice::default()
                },
            ],
            ..identical.clone()
        };
        let problems = validate_brief(&DesignBrief {
            forks: vec![spelled_wrong],
            ..DesignBrief::default()
        })
        .expect_err("a misspelled path inside a choice");
        assert!(
            problems.iter().any(|p| p.contains("storage.sdcard")),
            "{problems:?}"
        );

        // And the real one is fine: two answers that bring two different capabilities.
        let real = validate_brief(&DesignBrief {
            forks: vec![BriefFork {
                choices: vec![
                    BriefChoice {
                        label: "SD card".to_string(),
                        requires: vec!["storage.sd".to_string()],
                        suggests: vec!["logger".to_string()],
                    },
                    BriefChoice {
                        label: "WiFi upload".to_string(),
                        requires: vec!["radio.wifi".to_string()],
                        suggests: vec!["uploader".to_string()],
                    },
                ],
                ..identical
            }],
            ..DesignBrief::default()
        });
        assert!(real.is_ok(), "{real:?}");
    }

    #[test]
    fn the_brief_request_asks_for_a_unit_for_each_thing_it_acts_on() {
        // The failure this fixes: a PM2.5 meter with a touch screen was read as units for the sensing
        // side only (`sampler`, `air_quality`), so the actor step opened with nothing that manages the
        // display or the touch — half the application, undesigned until the person noticed by hand. The
        // brief is told to suggest one unit for each thing the application senses *and* each thing it
        // acts on, so the decomposition arrives complete enough to only correct.
        let request = brief_request("a PM2.5 meter with a touch screen");
        for phrase in [
            "each thing it acts on",
            "(`view`)",
            "(`touch`)",
            "undesigned",
        ] {
            assert!(
                request.contains(phrase),
                "the brief request asks for a unit per thing it acts on, missing {phrase:?}:\n{request}"
            );
        }
    }

    #[test]
    fn a_brief_that_names_a_capability_nobody_knows_is_repaired() {
        // A misspelled capability is the failure the brief phase can catch: an unknown path is a typo,
        // not a new capability, so it is fixed in a repair round rather than reaching the person.
        let broken = PM25_BRIEF.replace("sensing.particulate", "sensing.particle");
        let llm = FakeLlm::new(vec![Ok(broken), Ok(PM25_BRIEF.to_string())]);
        let brief = brief_with(&llm).expect("the repaired answer is the brief");

        assert_eq!(brief.framework, Some(ApplicationFramework::Actors));
        let prompts = llm.prompts();
        assert_eq!(prompts.len(), 2, "the answer was repaired once");
        assert!(
            prompts[1].contains("sensing.particle"),
            "the repair turn names the bad path:\n{}",
            prompts[1]
        );
    }

    #[test]
    fn a_brief_with_no_framework_is_still_a_brief() {
        // A description too thin to place on either side of the rule is an answer, not a blank row: the
        // person chooses the framework at the board step anyway, so an absent one is fine here — and so is
        // a brief with no readings at all, because every point it did not read is a row the person can see
        // is empty rather than a count they cannot account for.
        let thin = r#"{ "summary": "something that reads a sensor", "requires": ["sensing.temperature"] }"#;
        let llm = FakeLlm::new(vec![Ok(thin.to_string())]);
        let brief = brief_with(&llm).expect("a framework is optional in a brief");
        assert_eq!(brief.framework, None);
        assert_eq!(brief.requires, vec!["sensing.temperature".to_string()]);
        assert!(brief.points.is_empty() && brief.forks.is_empty());
    }

    #[test]
    fn the_brief_phase_gives_up_naming_what_was_wrong() {
        let broken = PM25_BRIEF.replace("sensing.particulate", "sensing.particle");
        let llm = FakeLlm::new(vec![Ok(broken)]);
        let err = brief_with(&llm).expect_err("no valid brief, so a refusal");
        assert!(
            err.contains("no valid brief in 3 attempts"),
            "the attempts are bounded: {err}"
        );
        assert!(
            err.contains("sensing.particle"),
            "and the refusal names the bad path: {err}"
        );
        assert_eq!(llm.prompts().len(), MAX_DESIGN_ATTEMPTS);
    }

    #[test]
    fn an_unreachable_llm_is_reported_for_the_brief_too() {
        let llm = FakeLlm::new(vec![Err("no API key configured".to_string())]);
        let err = brief_with(&llm).expect_err("no answer, so a refusal");
        assert!(err.contains("was not answered"), "{err}");
        assert!(err.contains("no API key configured"), "{err}");
        assert_eq!(llm.prompts().len(), 1, "an unreachable LLM is not retried");
    }

    // --- the composition: a brief and a board read into a design -----------------------------------

    /// The board a compose turn is given, written the way the catalogue writes one — the same facts
    /// the prompt carries and the answer is checked against.
    fn compose_board() -> BoardFacts {
        BoardFacts::from_blocks(
            "m5stack-core-s3",
            "esp32s3",
            "m5stack_core_s3",
            &serde_json::json!({
                "pins": { "grove": { "a": { "i2c": ["GPIO2", "GPIO1"] } } },
                "devices": {},
                "realized": {
                    "media": { "display": { "interface": "spi" }, "touch": {} },
                    "radio": { "wifi": {} }
                },
                "companions": [],
            }),
        )
    }

    /// One run of the compose phase against a fake LLM, over the PM2.5 meter's brief and board.
    fn compose_with(llm: &FakeLlm) -> Result<ApplicationSpec, String> {
        compose_brief_with(
            llm,
            parse_brief(PM25_BRIEF).expect("the brief fixture parses"),
        )
    }

    /// The same run over **a brief of the caller's** — the compose leg takes a brief, not a description,
    /// so a test about a decision the brief carries starts from the brief that carries it.
    fn compose_brief_with(llm: &FakeLlm, brief: DesignBrief) -> Result<ApplicationSpec, String> {
        let llm = llm.clone();
        let board = compose_board();
        tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(compose_application(
                &brief,
                &board,
                None,
                "air_quality_meter",
                move |prompt| {
                    let llm = llm.clone();
                    async move { llm.call(prompt).await }
                },
            ))
    }

    #[test]
    fn a_valid_composition_is_read_without_repair() {
        let llm = FakeLlm::new(vec![Ok(PM25_METER.to_string())]);
        let spec = compose_with(&llm).expect("a valid answer is the composition");

        assert_eq!(spec.framework, ApplicationFramework::Actors);
        assert_eq!(spec.board.board, "m5stack-core-s3");
        assert!(spec.resources.iter().any(|r| r.name == "sps30"));
        assert_eq!(llm.prompts().len(), 1, "one round trip, no repair");
    }

    #[test]
    fn the_compose_request_carries_the_board_the_brief_and_its_decisions() {
        let brief = parse_brief(PM25_BRIEF).expect("the brief fixture parses");
        let request = compose_request(&brief, &compose_board(), None, "air_quality_meter");

        // The board's **real wiring**, not its name: the pin function a resource may be placed on.
        assert!(request.contains("grove.a"), "the wiring is in the request");
        // The board the design must state, copied rather than invented.
        assert!(
            request.contains("m5stack-core-s3"),
            "the board id is stated"
        );
        // The brief's capabilities, as the vocabulary the design's roles are checked against.
        assert!(request.contains("sensing.particulate"));
        // And the decision the brief supplied where the description was silent — carried verbatim,
        // so the composition cannot silently re-decide a point the person had seen.
        assert!(
            request
                .contains("a screen that says the reading is unavailable, keeping the last value"),
            "the brief's `decided` cell is carried into the compose request"
        );
        // No library was read, so the request says so rather than letting `existing` be a guess.
        assert!(request.contains("None was read"), "{request}");
    }

    /// One run of the compose phase with a **library** in hand — the case `source: existing` is a
    /// checkable claim about.
    fn compose_with_library(
        llm: &FakeLlm,
        library: &LibraryFacts,
    ) -> Result<ApplicationSpec, String> {
        let llm = llm.clone();
        let board = compose_board();
        let brief = parse_brief(PM25_BRIEF).expect("the brief fixture parses");
        tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(compose_application(
                &brief,
                &board,
                Some(library),
                "ble_publisher",
                move |prompt| {
                    let llm = llm.clone();
                    async move { llm.call(prompt).await }
                },
            ))
    }

    /// A library as the design sees it: names, kinds and what each one provides.
    fn library_with(
        components: &[(
            &str,
            Option<crate::build::idf_projects::ComponentKind>,
            &[&str],
        )],
    ) -> LibraryFacts {
        LibraryFacts {
            root: "/tmp/idf".to_string(),
            components: components
                .iter()
                .map(|(name, kind, provides)| LibraryComponent {
                    name: name.to_string(),
                    kind: *kind,
                    provides: provides.iter().map(|path| path.to_string()).collect(),
                })
                .collect(),
            hints: None,
        }
    }

    /// The library list a design reads states **what each component is and what it provides** — the
    /// fact that lets a model answer `radio.bluetooth` with the library's `ble` rather than inventing a
    /// driver beside it.
    #[test]
    fn the_library_list_states_what_each_component_is_and_provides() {
        use crate::build::idf_projects::ComponentKind;

        let library = library_with(&[
            ("ble", Some(ComponentKind::Library), &["radio.bluetooth"]),
            ("sen66", Some(ComponentKind::Driver), &[]),
            ("handwritten", None, &[]),
        ]);
        let brief = parse_brief(PM25_BRIEF).expect("the brief fixture parses");
        let request = compose_request(&brief, &compose_board(), Some(&library), "ble_publisher");

        assert!(
            request.contains("`ble` (library, provides `radio.bluetooth`)"),
            "the component that provides the radio is named as such:\n{request}"
        );
        assert!(
            request.contains("`sen66` (driver)"),
            "a driver is named as a driver, with no `provides` invented:\n{request}"
        );
        assert!(
            request.contains("`handwritten` (kind unstated)"),
            "an unstated kind is said, not assumed:\n{request}"
        );
        // The rules the list exists to make answerable.
        assert!(
            request.contains("`library` is named **once**"),
            "the request says a library component has no `resources` entry:\n{request}"
        );
        assert!(
            request.contains("not a `driver` on a `bus`"),
            "the request says the radio is not a driver on a bus:\n{request}"
        );
    }

    /// A design's shape: one component and the two actors it sits between, named by `component`.
    fn ble_design(component: &str) -> String {
        format!(
            r#"{{
              "framework": "actors",
              "justification": "a BLE peripheral publishing a reading",
              "board": {{ "board": "m5stack-core-s3", "chip": "esp32s3", "bsp": "m5stack_core_s3" }},
              "units": [
                {{ "id": "{component}", "kind": "component", "role": "library", "source": "existing",
                   "provides": "the BLE stack" }},
                {{ "id": "sampler", "kind": "actor", "message": "Tick",
                   "uses": ["{component}"], "sends_to": ["publisher"] }},
                {{ "id": "publisher", "kind": "actor", "message": "Reading", "sends_to": [] }}
              ],
              "wiring": ["sampler -> publisher"]
            }}"#
        )
    }

    /// **`source: existing` is checked against the library at compose time** — the same reconciliation
    /// the scaffold runs, moved to where the design is written. A component the library does not have
    /// is a repair problem, and the answer that names a component it *does* have composes.
    #[test]
    fn a_component_the_library_does_not_have_is_a_repair_turn() {
        use crate::build::idf_projects::ComponentKind;

        let library = library_with(&[("ble", Some(ComponentKind::Library), &["radio.bluetooth"])]);
        let llm = FakeLlm::new(vec![Ok(ble_design("ble_stream")), Ok(ble_design("ble"))]);
        let spec = compose_with_library(&llm, &library).expect("the corrected answer composes");

        assert!(
            spec.units.iter().any(|unit| unit.id == "ble"),
            "the library's own component is the one that composes: {:?}",
            spec.units
        );
        assert!(
            spec.units.iter().all(|unit| unit.id != "ble_stream"),
            "the invented component is gone: {:?}",
            spec.units
        );

        let prompts = llm.prompts();
        assert_eq!(
            prompts.len(),
            2,
            "one refusal, then the answer that composes"
        );
        assert!(
            prompts[1].contains("ble_stream"),
            "the repair turn names the component the library does not have:\n{}",
            prompts[1]
        );
        assert!(
            prompts[1].contains("does not"),
            "and says the library does not have it:\n{}",
            prompts[1]
        );
    }

    /// A model that will not stop calling a component `existing` is **refused**, not quietly written as
    /// a stub or a driver — the design is held to the library it states.
    #[test]
    fn a_component_the_library_does_not_have_never_composes() {
        use crate::build::idf_projects::ComponentKind;

        let library = library_with(&[("ble", Some(ComponentKind::Library), &["radio.bluetooth"])]);
        // The fake repeats its last answer, so every attempt states the same wrong component.
        let llm = FakeLlm::new(vec![Ok(ble_design("ble_stream"))]);
        let err = compose_with_library(&llm, &library).expect_err("unfixed, so a refusal");

        assert!(err.contains("ble_stream"), "the refusal names it:\n{err}");
        assert!(
            err.contains("the library already has"),
            "and names the claim that is wrong:\n{err}"
        );
    }

    // --- the brief's message contracts: one decision, carried -----------------------------------------

    /// One field as a brief states one: a name, the type it crosses the edge as, and the line above it.
    fn field(name: &str, kind: &str) -> MessageField {
        MessageField {
            name: name.to_string(),
            r#type: Some(kind.to_string()),
            description: Some(format!("what {name} carries")),
        }
    }

    /// The PM2.5 meter's brief **with the contract it should have decided**: the shape of the `Reading`
    /// its `air_quality` actor receives. The fixture itself stays contract-free, so the ordinary case —
    /// a brief that decided no shape — keeps its own tests.
    fn brief_with_a_reading_contract() -> DesignBrief {
        let mut brief = parse_brief(PM25_BRIEF).expect("the brief fixture parses");
        brief.contracts.push(BriefContract {
            message: "Reading".to_string(),
            description: Some("one particulate sample, as a plain value".to_string()),
            fields: vec![field("pm_2_5", "uint16"), field("pm_10", "uint16")],
        });
        brief
    }

    #[test]
    fn a_brief_contract_is_a_message_and_its_fields_or_it_is_refused() {
        // A contract is the one part of a brief that becomes a `struct`, so its names are checked where
        // the model can still be told — a message name, field names, each stated once. Everything else
        // in a brief is prose and is deliberately not read.
        let contract = |message: &str, fields: Vec<MessageField>| BriefContract {
            message: message.to_string(),
            description: None,
            fields,
        };
        let problems_of = |contract: BriefContract| {
            validate_brief(&DesignBrief {
                contracts: vec![contract],
                ..DesignBrief::default()
            })
        };

        let problems = problems_of(contract("", vec![field("pm_2_5", "uint16")]))
            .expect_err("a contract with no message carries nothing");
        assert!(problems[0].contains("names no message"), "{problems:?}");

        // A name with no fields is a declared stub, which the decomposition states by naming the message
        // at all — so it is not a contract, and arriving in `messages:` it would look like a decision.
        let problems =
            problems_of(contract("Reading", vec![])).expect_err("a shape with no fields");
        assert!(problems[0].contains("states no `fields`"), "{problems:?}");

        let problems = problems_of(contract("Reading", vec![field("pm 2.5", "uint16")]))
            .expect_err("a field that is not an identifier");
        assert!(problems[0].contains("not a name"), "{problems:?}");

        let problems = problems_of(contract(
            "Reading",
            vec![field("pm_2_5", "uint16"), field("pm_2_5", "float")],
        ))
        .expect_err("one field written twice");
        assert!(
            problems[0].contains("states the field 'pm_2_5' twice"),
            "{problems:?}"
        );

        // Two contracts for one message are two shapes with nothing to say which the design used — and
        // the ids are normalised, so `Reading` and `reading` are the same message.
        let problems = validate_brief(&DesignBrief {
            contracts: vec![
                contract("Reading", vec![field("pm_2_5", "uint16")]),
                contract("reading", vec![field("pm_10", "uint16")]),
            ],
            ..DesignBrief::default()
        })
        .expect_err("the same message twice");
        assert!(
            problems.iter().any(|problem| problem.contains("twice")),
            "{problems:?}"
        );

        // And a contract that holds together is not a problem: one name, two fields, in order.
        validate_brief(&DesignBrief {
            contracts: vec![contract(
                "Reading",
                vec![field("pm_2_5", "uint16"), field("pm_10", "uint16")],
            )],
            ..DesignBrief::default()
        })
        .expect("a message name and its field names");
    }

    #[test]
    fn the_brief_request_asks_for_the_shape_a_message_carries() {
        // The brief prompt already told the model its proposals belong in `decided`, naming a message's
        // shape among them — so a shape decided there was thrown away at decomposition time and retyped
        // in the fill. The prompt now says where a shape goes, and what a contract is not.
        let request = brief_request("a PM2.5 meter with a touch screen");
        for phrase in [
            "\"contracts\": [",
            "the **shape of a message** you decided",
            "A contract is a **type, never a mailbox**",
            "Empty is the ordinary",
            "state it in `contracts` as well",
        ] {
            assert!(
                request.contains(phrase),
                "the brief request asks for a message's shape, missing {phrase:?}:\n{request}"
            );
        }
    }

    #[test]
    fn the_compose_request_carries_the_contract_the_brief_decided() {
        let request = compose_request(
            &brief_with_a_reading_contract(),
            &compose_board(),
            None,
            "air_quality_meter",
        );
        // The shape itself, field by field, so the model declares it rather than inventing a second one.
        assert!(
            request.contains("Message contracts it decided"),
            "the contract is in the request:\n{request}"
        );
        assert!(
            request.contains("`Reading` — one particulate sample, as a plain value"),
            "the message and its line are carried:\n{request}"
        );
        assert!(
            request.contains("`pm_2_5` (uint16) — what pm_2_5 carries"),
            "a field's name, type and line are carried:\n{request}"
        );
        // And the rule that makes them decisions rather than suggestions.
        assert!(
            request.contains("are decisions, not suggestions"),
            "the rule is stated:\n{request}"
        );
    }

    #[test]
    fn the_compose_request_says_a_component_is_used_never_wired() {
        // The mistake a live run made on every attempt: a BLE driver written as though it were the
        // actor that owns it — one id declared as both a component and an actor, and an edge naming
        // the component. The checks refuse both (`'{id}' is declared twice`, `the wiring connects
        // '{id}', which is a component — a component has no ports and no mailbox`), but a model that
        // never read the rule re-made the same error three times. So the request states the rule in
        // the checks' own words, before the first answer is written.
        let request = compose_request(
            &parse_brief(PM25_BRIEF).expect("the brief fixture parses"),
            &compose_board(),
            None,
            "air_quality_meter",
        );

        for phrase in [
            "A `component` is **used, never wired**",
            "has no ports and no",
            "Wire the unit that *uses* it",
            "**two units with two ids**",
            "declared **once**",
            "is named **twice**",
        ] {
            assert!(
                request.contains(phrase),
                "the compose request states the component rule, missing {phrase:?}:\n{request}"
            );
        }
    }

    #[test]
    fn a_brief_contract_becomes_the_fields_of_the_message_it_decided() {
        // The gap `docs/composition-stages.md` opened with: the shape of a message is decided at brief
        // time, named at decomposition time, and re-decided by hand in the fill. The meter below names
        // `Reading` and declares nothing about it, so every field asserted here is the **brief's**
        // decision carried — the model never wrote one, and still the design states them.
        let llm = FakeLlm::new(vec![Ok(PM25_METER.to_string())]);
        let spec = compose_brief_with(&llm, brief_with_a_reading_contract())
            .expect("a valid answer is the composition");

        assert_eq!(
            llm.prompts().len(),
            1,
            "nothing to repair: the contract is carried, not asked for"
        );
        let reading = spec
            .message_decl("Reading")
            .expect("the brief's contract declares the message it decided");
        assert_eq!(
            reading
                .fields
                .iter()
                .map(|held| (held.name.as_str(), held.r#type.as_deref()))
                .collect::<Vec<_>>(),
            vec![("pm_2_5", Some("uint16")), ("pm_10", Some("uint16"))],
            "the brief's fields, in the brief's order"
        );
        assert_eq!(
            reading.description.as_deref(),
            Some("one particulate sample, as a plain value"),
            "and the sentence that leads the generated type's doc comment"
        );
        validate(&spec).expect("a carried contract is a valid declaration");

        // A file's worth of design, not only an answer's: `composition.spire` is where the scaffold reads
        // it, so the fields have to survive the render.
        let rendered = crate::build::idf_projects::render_composition(&spec)
            .expect("the composition renders as a file");
        assert!(
            rendered.contains("pm_2_5"),
            "the brief's fields reach the file:\n{rendered}"
        );
    }

    #[test]
    fn a_contract_for_a_message_the_design_never_names_is_not_declared() {
        // The decomposition is where the design decides what exists, so a brief may propose a shape for a
        // message it did not end up using. Declaring it anyway would be refused — a type nothing receives
        // is invented — so the promotion leaves the decision in the brief instead of failing the design
        // for a proposal the decomposition declined.
        let mut brief = parse_brief(PM25_BRIEF).expect("the brief fixture parses");
        brief.contracts.push(BriefContract {
            message: "Verdict".to_string(),
            description: Some("a decision the decomposition never asked for".to_string()),
            fields: vec![field("ok", "bool")],
        });
        let llm = FakeLlm::new(vec![Ok(PM25_METER.to_string())]);
        let spec = compose_brief_with(&llm, brief).expect("the design itself stands");

        assert!(
            spec.message_decl("Verdict").is_none(),
            "nothing receives it, so nothing declares it: {:?}",
            spec.messages
        );
        assert_eq!(
            llm.prompts().len(),
            1,
            "and it is not a repair round either"
        );
        validate(&spec).expect("the design is unchanged by an unused proposal");
    }

    #[test]
    fn a_contract_the_composition_contradicts_is_repaired_rather_than_overwritten() {
        // The one disagreement the promotion cannot settle by itself: the brief decided `uint16` and the
        // answer states `float`. Neither silently wins — the design is refused and the repair turn names
        // the line to write, because a composition that contradicts its own brief is a thing a person
        // should see refused rather than quietly corrected.
        let contradicts = PM25_METER.replace(
            "\"units\": [",
            "\"messages\": [ { \"id\": \"Reading\", \"fields\": [ \
             { \"name\": \"pm_2_5\", \"type\": \"float\" } ] } ],\n      \"units\": [",
        );
        assert_ne!(contradicts, PM25_METER, "the fixture has a `units` list");
        let llm = FakeLlm::new(vec![Ok(contradicts), Ok(PM25_METER.to_string())]);
        let spec = compose_brief_with(&llm, brief_with_a_reading_contract())
            .expect("the second answer agrees with the brief");

        let prompts = llm.prompts();
        assert_eq!(prompts.len(), 2, "the disagreement is a repair round");
        assert!(
            prompts[1].contains("the brief decided `uint16`"),
            "the repair turn names the decision it is being held to:\n{}",
            prompts[1]
        );
        let reading = spec.message_decl("Reading").expect("the message");
        assert_eq!(
            reading
                .fields
                .iter()
                .find(|held| held.name == "pm_2_5")
                .and_then(|held| held.r#type.as_deref()),
            Some("uint16"),
            "the field the brief decided, as the brief decided it"
        );
    }

    #[test]
    fn a_contract_refines_a_declared_message_rather_than_replacing_it() {
        // Two stages meet on one type here: `DECLARED_READING` states the shape, and the brief decided
        // three of its fields. What the design added stays (that is the refinement the decomposition is
        // for), what only the brief named is added, and an empty cell on either side is filled rather
        // than left as a gap — while the type's own sentence stays the design's, because it has one.
        let mut spec = spec(DECLARED_READING);
        let brief = DesignBrief {
            contracts: vec![BriefContract {
                message: "Reading".to_string(),
                description: Some("the brief's line for the type".to_string()),
                fields: vec![
                    field("pm_2_5", "uint16"),
                    MessageField {
                        name: "pm_10".to_string(),
                        r#type: Some("uint16".to_string()),
                        description: Some("the brief's line for pm_10".to_string()),
                    },
                    field("humidity", "float"),
                ],
            }],
            ..DesignBrief::default()
        };

        let problems = promote_contracts(&brief, &mut spec);
        assert!(problems.is_empty(), "nothing here disagrees: {problems:?}");

        let reading = spec.message_decl("Reading").expect("declared");
        assert_eq!(
            reading
                .fields
                .iter()
                .map(|held| held.name.as_str())
                .collect::<Vec<_>>(),
            vec!["pm_2_5", "pm_10", "temperature", "humidity"],
            "the design's fields keep their order and the brief's new one is added"
        );
        assert_eq!(
            reading.fields[0].description.as_deref(),
            Some("PM2.5 as a raw count"),
            "a line the design already wrote is not overwritten"
        );
        assert_eq!(
            reading.fields[1].description.as_deref(),
            Some("the brief's line for pm_10"),
            "a line the design left empty is filled from the brief"
        );
        assert_eq!(
            reading.description.as_deref(),
            Some("One SPS30 sample, as the driver reported it."),
            "the type keeps the design's own sentence"
        );
        validate(&spec).expect("the merged design holds together");
    }

    #[test]
    fn a_contract_on_a_set_names_the_kinds_to_choose_between() {
        // A set is a `std::variant` of its kinds, so a contract naming the set's id cannot be carried
        // anywhere: the fields belong to a kind, and nothing here can guess which one the brief meant.
        // Refused with the kinds named, rather than dropping the decision or picking for the person.
        let mut spec = spec(SUPERVISED_TRIAGE);
        let brief = DesignBrief {
            contracts: vec![BriefContract {
                message: "supervision".to_string(),
                description: None,
                fields: vec![field("pm_2_5", "uint16")],
            }],
            ..DesignBrief::default()
        };

        let problems = promote_contracts(&brief, &mut spec);
        assert_eq!(problems.len(), 1, "one problem, named once: {problems:?}");
        assert!(
            problems[0].contains("declares it as a **set**"),
            "{problems:?}"
        );
        assert!(
            problems[0].contains("Reading, Command, Heartbeat"),
            "and the kinds it has to choose between: {problems:?}"
        );
        assert_eq!(spec.messages.len(), 1, "the set is untouched");
        assert!(spec.messages[0].fields.is_empty());
    }

    #[test]
    fn a_composition_naming_an_unknown_capability_is_repaired() {
        // The words a model reaches for: `sensing.pm25` reads like a capability and is not one.
        let broken = PM25_METER.replace("sensing.particulate", "sensing.pm25");
        let llm = FakeLlm::new(vec![Ok(broken), Ok(PM25_METER.to_string())]);
        let spec = compose_with(&llm).expect("the second answer is valid");

        assert!(spec
            .resources
            .iter()
            .any(|resource| resource.roles.contains(&"sensing.particulate".to_string())));
        let prompts = llm.prompts();
        assert_eq!(prompts.len(), 2, "one repair round trip");
        assert!(
            prompts[1].contains("sensing.pm25"),
            "the repair turn carries the answer it is asking to fix"
        );
    }

    #[test]
    fn a_composition_putting_a_part_on_a_bus_the_board_lacks_is_repaired() {
        // `grove.a` is the wiring this board states; `grove.z` is the port a model guessed.
        let broken = PM25_METER.replace("grove.a", "grove.z");
        let llm = FakeLlm::new(vec![Ok(broken), Ok(PM25_METER.to_string())]);
        let spec = compose_with(&llm).expect("the second answer is on a real bus");

        assert!(spec
            .resources
            .iter()
            .all(|resource| resource.bus == "grove.a"));
        assert_eq!(llm.prompts().len(), 2, "the board's facts are the check");
    }

    #[test]
    fn a_composition_declaring_one_unit_id_twice_is_repaired() {
        let broken = PM25_METER.replace("\"id\": \"view\"", "\"id\": \"air_quality\"");
        assert_ne!(broken, PM25_METER, "the fixture names a `view` unit");
        let llm = FakeLlm::new(vec![Ok(broken), Ok(PM25_METER.to_string())]);
        let spec = compose_with(&llm).expect("the second answer names each unit once");

        assert!(spec.units.iter().any(|unit| unit.id == "view"));
        assert_eq!(
            spec.units
                .iter()
                .filter(|unit| unit.id == "air_quality")
                .count(),
            1
        );
        assert_eq!(llm.prompts().len(), 2);
    }

    #[test]
    fn the_compose_phase_gives_up_naming_what_was_wrong() {
        let broken = PM25_METER.replace("sensing.particulate", "sensing.pm25");
        let llm = FakeLlm::new(vec![Ok(broken)]);
        let err = compose_with(&llm).expect_err("no valid composition, so a refusal");

        assert!(
            err.contains("no valid composition in 3 attempts"),
            "the attempts are bounded: {err}"
        );
        assert!(
            err.contains("sensing.pm25"),
            "and the refusal names the bad path: {err}"
        );
        assert_eq!(llm.prompts().len(), MAX_DESIGN_ATTEMPTS);
    }

    #[test]
    fn an_unreachable_llm_is_reported_for_the_composition_too() {
        let llm = FakeLlm::new(vec![Err("no API key configured".to_string())]);
        let err = compose_with(&llm).expect_err("no answer, so a refusal");
        assert!(err.contains("was not answered"), "{err}");
        assert!(err.contains("no API key configured"), "{err}");
        assert_eq!(llm.prompts().len(), 1, "an unreachable LLM is not retried");
    }

    // --- the composition file: `composition.spire`, the source a person opens ---------------------

    /// The canonical **composition file** — the YAML a person opens. Read from disk rather than held as
    /// a const, because the point of the file is that it *is* a file: the test that opens it is the test
    /// that proves spire-esp32 can.
    fn composition_file() -> String {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/example-composition.spire");
        std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("{} is not readable: {e}", path.display()))
    }

    #[test]
    fn the_composition_file_opens_into_the_spec() {
        // The project file a person edits is a complete composition: it parses, it validates, and its
        // units are the ones a reviewer reads.
        let spec = parse_composition(&composition_file())
            .unwrap_or_else(|e| panic!("the canonical composition should parse: {e}"));
        assert_eq!(spec.framework, ApplicationFramework::Actors);
        assert_eq!(spec.board.chip, "esp32s3");
        assert_eq!(spec.board.bsp, "m5stack_core_s3");
        validate(&spec).expect("the canonical composition validates");

        let by_id = |id: &str| spec.units.iter().find(|u| u.id == id).expect(id);
        assert_eq!(by_id("sps30").role, Some(ComponentRole::Driver));
        assert_eq!(by_id("air_quality").message.as_deref(), Some("Reading"));
        assert_eq!(
            by_id("air_quality").uses,
            vec!["rolling_average".to_string()]
        );
        // The class a wrapped component's header declares is **in the file a person edits**: a unit that
        // holds it needs the type, and it is not derivable from the id (`ble` declares `Peripheral`).
        assert_eq!(
            by_id("rolling_average").type_name.as_deref(),
            Some("rolling_average::RollingAverage"),
            "the composition the documentation shows states the wrapped component's type"
        );
        // And the **resources** layer is in the file a person opens, not only in the prompt: the example
        // is what teaches the format, so a layer missing from it is a layer nobody writes.
        let display = spec
            .resource("display")
            .expect("the board's own display is declared");
        assert_eq!(display.roles, vec!["media.display".to_string()]);
        assert_eq!(display.via, Some(ResourceVia::Board));
        let sps30 = spec
            .resource("sps30")
            .expect("the added sensor is declared");
        assert_eq!(sps30.via, Some(ResourceVia::Library));
        assert_eq!(sps30.address, "0x69", "a quoted address keeps its text");
        assert_eq!(spec.resources.len(), 5, "the example shows the layer whole");
        // The facet annotations converge into the units, not into a block of their own.
        assert!(by_id("sampler").sleeps);
        assert_eq!(by_id("sampler").wake.as_deref(), Some("timer@1s"));
        // And the product-wide facts sit in the facet blocks.
        assert_eq!(spec.power.as_ref().unwrap().target_days, Some(30));
        assert_eq!(
            spec.storage.as_ref().unwrap().medium.as_deref(),
            Some("flash")
        );
        assert_eq!(
            spec.network.as_ref().unwrap().transport.as_deref(),
            Some("wifi")
        );
        assert_eq!(
            spec.security.as_ref().unwrap().requires,
            vec!["tls".to_string()]
        );

        // The **English** rides in the file a person opens, at both levels: the whole application's prose
        // and each actor's own sentence. No rule read it — the `validate` call above passed — which is the
        // point: the words are the person's, and the structure is what is checked.
        assert!(
            spec.description.contains("air-quality monitor"),
            "the whole-application prose is read: {:?}",
            spec.description
        );
        assert_eq!(
            by_id("view").description.as_deref(),
            Some("paints the reading and pages between the three screens on a gesture.")
        );
        // A unit that states none is honestly absent, not an empty string.
        assert!(by_id("sps30").description.is_none());

        // And the **messages** layer is in the file for the same reason the resources layer is: the example
        // is what teaches the format, so a layer missing from it is a layer nobody writes. It holds both
        // kinds of declaration — a **type** with fields, and a **set** whose kinds include that type.
        let reading = spec
            .messages
            .iter()
            .find(|d| d.id == "Reading")
            .expect("the reading air_quality posts is declared as a type");
        assert_eq!(
            reading
                .fields
                .iter()
                .map(|f| f.name.as_str())
                .collect::<Vec<_>>(),
            vec!["pm_2_5", "pm_10"],
            "the declared type carries the fields the design decided"
        );
        assert_eq!(reading.fields[0].r#type.as_deref(), Some("uint16"));
        assert_eq!(
            reading.fields[0].description.as_deref(),
            Some("PM2.5 as a raw count, µg/m³")
        );
        assert_eq!(
            reading.fields[1].description, None,
            "a field may omit its description"
        );
        let set = spec
            .messages
            .iter()
            .find(|d| d.id == "screen_update")
            .expect("the view's inbox is a declared set");
        assert_eq!(
            set.kinds,
            vec!["Reading".to_string(), "Gesture".to_string()],
            "the set's kinds are shared types, and a declared one is named by id"
        );
        assert_eq!(
            by_id("view").message.as_deref(),
            Some("screen_update"),
            "the view's inbox is the declared set, not a bare message"
        );
    }

    /// The **SEN66 reader**'s composition — the design as it lives in the application's own repository,
    /// `sen66-reader/composition.spire`. Read from disk for the same reason the canonical example is: it
    /// *is* a file, and a design of this size (four actors, three devices, ten kinds, eight edges) is
    /// exactly the one that drifts when nobody opens it.
    ///
    /// `None` on a machine that does not carry the project — the application is its own repository, and
    /// a workspace is free not to have it checked out beside the library. The claim is about the
    /// composition **format** holding a design of this size together, and a machine without the file has
    /// nothing to say about it, so the test skips rather than failing on a missing checkout.
    fn sen66_reader_composition() -> Option<String> {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../sen66-reader/composition.spire");
        match std::fs::read_to_string(&path) {
            Ok(text) => Some(text),
            Err(e) => {
                eprintln!("skipped: {} is not readable: {e}", path.display());
                None
            }
        }
    }

    #[test]
    fn the_sen66_reader_composition_holds_together() {
        let Some(text) = sen66_reader_composition() else {
            return;
        };
        let spec = parse_composition(&text)
            .unwrap_or_else(|e| panic!("the SEN66 reader's composition should parse: {e}"));
        validate(&spec).expect("the SEN66 reader's composition validates");

        assert_eq!(spec.framework, ApplicationFramework::Actors);
        assert_eq!(spec.board.board, "waveshare-esp32-p4-nano");
        assert_eq!(spec.board.chip, "esp32p4");
        assert_eq!(spec.board.bsp, "waveshare/esp32_p4_nano");
        assert_eq!(spec.board.hal, "bsp");
        // The **build facts** the composition states for the unit's own silicon: this reader's P4 is a
        // v1.3 part and ESP-IDF's P4 default is v3.x, so the revision floor is written here rather than
        // hand-added to a `sdkconfig.defaults` a re-scaffold would overwrite.
        assert_eq!(
            spec.board.sdkconfig,
            vec![
                "CONFIG_ESP32P4_SELECTS_REV_LESS_V3=y".to_string(),
                "CONFIG_ESP32P4_REV_MIN_100=y".to_string(),
            ],
            "the composition carries the revision floor the generated `sdkconfig.defaults` needs"
        );

        // Four actors. `sensor` and `hub` are named for what they do rather than for the part they wrap,
        // because `sen66` and `ble` are the library's component ids and a unit may not share one with a
        // component.
        let by_id = |id: &str| spec.units.iter().find(|u| u.id == id).expect(id);
        let actors: Vec<&str> = spec
            .units
            .iter()
            .filter(|u| u.kind == UnitKind::Actor)
            .map(|u| u.id.as_str())
            .collect();
        assert_eq!(actors, vec!["clock", "sensor", "hub", "storage"]);

        // Ownership is 1:1 — one actor per device, and the component that drives it is the one the
        // resource names. The clock is the exception the board forces: there is no RTC part to own, so
        // it keeps the wall time itself and uses no device.
        assert_eq!(by_id("sensor").uses, vec!["sen66".to_string()]);
        assert_eq!(by_id("storage").uses, vec!["sd_card".to_string()]);
        assert!(
            by_id("clock").uses.is_empty(),
            "the clock checks no device — it keeps its own time (no RTC part on this board)"
        );
        assert_eq!(
            by_id("hub").uses,
            vec!["radio".to_string(), "ble".to_string()]
        );

        // The pipeline the design keeps off the hub's control path, and the hub's own multi-kind inbox.
        assert!(spec.wiring.contains(&"clock -> sensor".to_string()));
        assert!(spec.wiring.contains(&"sensor -> storage".to_string()));
        assert_eq!(by_id("hub").message.as_deref(), Some("hub_inbox"));
        assert_eq!(
            spec.message_set("hub_inbox")
                .expect("the hub's inbox")
                .kinds
                .len(),
            9,
            "readings and status in, commands out"
        );

        // The three devices, each reached the way this board actually reaches it. No RTC resource: the
        // board has no RTC part, so the clock keeps its own time rather than declaring one.
        let sen66 = spec.resource("sen66").expect("the sensor is declared");
        assert_eq!(sen66.address, "0x6B");
        assert_eq!(
            sen66.roles.len(),
            6,
            "one device, every capability it is — not a role per reading"
        );
        let radio = spec.resource("radio").expect("the companion is declared");
        assert_eq!(radio.roles, vec!["radio.bluetooth".to_string()]);
        assert_eq!(radio.via, Some(ResourceVia::Published));
        assert!(
            spec.resource("rtc").is_none(),
            "there is no RTC part on this board to declare"
        );
        assert_eq!(
            spec.resource("sd_card")
                .expect("the card is declared")
                .roles,
            vec!["storage.sd".to_string()]
        );

        // The card's driver is the library's: the resource is `via: library` and the library carries
        // `sd_card.hpp` (`SdCard(const char* mount_point)`), so the unit must be `existing`. What a
        // composition alone can say is `stub`; whether that word is true is a fact about the tree, so
        // the assertion lives where the design is set against the library
        // (`idf_projects::a_component_the_library_carries_is_resolved_as_existing`).
        assert_eq!(
            spec.resource("sd_card").expect("the card is declared").via,
            Some(ResourceVia::Library),
            "a card the library drives is reached `via: library`, which is the claim that decides it"
        );

        // And the rest of the settled story: no power reporting (there is no sense to report), the card
        // as the medium, and retention left unstated because it is still an open item.
        assert!(
            spec.power.is_none(),
            "power reporting is dropped, so no budget is claimed"
        );
        assert!(spec.security.is_none(), "the link posture is still open");
        assert_eq!(spec.storage.as_ref().unwrap().medium.as_deref(), Some("sd"));
        assert!(spec.storage.as_ref().unwrap().retention.is_none());

        // The **wire contract**: the service a phone discovers and the six characteristics under it —
        // three the hub publishes on, three a phone writes to. This is the seam the hub's fill was
        // blocked on: without it the UUIDs a phone must match lived in no design at all.
        let ble = spec
            .network
            .as_ref()
            .and_then(|net| net.ble.as_ref())
            .expect("the BLE transport states its wire contract");
        let service = ble.service.as_ref().expect("a service");
        assert_eq!(service.name, "sen66-remote");
        assert_eq!(service.uuid, "5e660000-0000-4000-8000-000000000001");
        assert_eq!(
            ble.characteristics.len(),
            6,
            "three published, three written"
        );
        let published: Vec<&str> = ble
            .characteristics
            .iter()
            .filter(|ch| ch.direction == Some(BleDirection::Notify))
            .map(|ch| ch.name.as_str())
            .collect();
        assert_eq!(published, vec!["sample", "storage_status", "ack"]);
        let written: Vec<&str> = ble
            .characteristics
            .iter()
            .filter(|ch| ch.direction == Some(BleDirection::Write))
            .map(|ch| ch.name.as_str())
            .collect();
        assert_eq!(written, vec!["control", "config", "time"]);

        // And it survives the round trip a scaffold makes: render the spec back into the file format and
        // read it again — a field the renderer drops would be a design nobody can re-open.
        let rendered =
            crate::build::idf_projects::render_composition(&spec).expect("it renders as a file");
        let again =
            parse_composition(&rendered).expect("the rendered composition parses in its turn");
        assert_eq!(spec, again, "a render and reparse is the identity");
    }

    /// A **BLE composition** whose wire contract is stated — the fixture the negative cases below
    /// break one field of, so each fault is one line and the contract it breaks stays visible.
    fn ble_composition() -> ApplicationSpec {
        spec(
            r#"{
              "framework": "actors",
              "justification": "a reading published over Bluetooth",
              "board": { "chip": "esp32p4", "bsp": "bsp", "hal": "bsp" },
              "resources": [
                { "name": "sht20", "role": "sensing.temperature", "via": "library",
                  "bus": "i2c", "address": "0x40" }
              ],
              "messages": [
                { "id": "Reading", "fields": [ { "name": "celsius", "type": "float" } ] }
              ],
              "units": [
                { "id": "sht20", "kind": "component", "role": "driver", "source": "existing",
                  "provides": "temperature", "bus": "i2c" },
                { "id": "hub", "kind": "actor", "message": "Reading", "uses": ["sht20"],
                  "sends_to": ["view"] },
                { "id": "view", "kind": "actor", "message": "Reading" }
              ],
              "wiring": [ "hub -> view" ],
              "network": {
                "transport": "ble",
                "ble": {
                  "service": {
                    "uuid": "5e660000-0000-4000-8000-000000000001",
                    "name": "sht20-remote"
                  },
                  "characteristics": [
                    { "name": "reading", "uuid": "5e660000-0000-4000-8000-000000000010",
                      "direction": "notify", "messages": ["Reading"] }
                  ]
                }
              }
            }"#,
        )
    }

    /// **The wire contract is a rule, not a comment.** A BLE composition that states one validates,
    /// and survives the render a scaffold makes — a field the renderer dropped would be a contract
    /// nobody could re-open.
    #[test]
    fn a_ble_composition_with_a_wire_contract_validates() {
        let spec = ble_composition();
        validate(&spec).expect("the stated contract validates");
        let rendered =
            crate::build::idf_projects::render_composition(&spec).expect("it renders as a file");
        let again = parse_composition(&rendered).expect("the rendered composition parses");
        assert_eq!(again, spec, "the contract survives a render and reparse");
    }

    /// **The seam the hub's fill was blocked on**: `transport: ble` with no service and no
    /// characteristics names the radio and nothing a phone can talk to.
    #[test]
    fn a_ble_transport_with_no_wire_contract_is_refused() {
        let mut spec = ble_composition();
        spec.network.as_mut().unwrap().ble = None;
        let problems = validate(&spec).expect_err("a BLE transport needs a contract");
        refused(&problems, "states no wire contract");
    }

    /// A contract on a transport that is not BLE is a contract for something the product does not do.
    #[test]
    fn a_wire_contract_on_a_non_ble_transport_is_refused() {
        let mut spec = ble_composition();
        spec.network.as_mut().unwrap().transport = Some("wifi".to_string());
        let problems = validate(&spec).expect_err("a wifi composition has no wire contract");
        refused(&problems, "`network.transport` is `wifi`");
    }

    /// A characteristic that names a message nobody declares is a slot a phone cannot encode.
    #[test]
    fn a_characteristic_naming_an_undeclared_message_is_refused() {
        let mut spec = ble_composition();
        spec.network
            .as_mut()
            .unwrap()
            .ble
            .as_mut()
            .unwrap()
            .characteristics[0]
            .messages = vec!["Missing".to_string()];
        let problems = validate(&spec).expect_err("the message is not declared");
        refused(
            &problems,
            "names the message 'Missing', which the design does not declare",
        );
    }

    /// A UUID a phone cannot match is refused, and so is a characteristic that does not say which way
    /// it faces — the two fields the fill would otherwise invent.
    #[test]
    fn a_uuid_no_phone_can_match_and_a_directionless_slot_are_refused() {
        let mut spec = ble_composition();
        {
            let ble = spec.network.as_mut().unwrap().ble.as_mut().unwrap();
            ble.service.as_mut().unwrap().uuid = "not-a-uuid".to_string();
            ble.characteristics[0].direction = None;
        }
        let problems = validate(&spec).expect_err("two broken fields, both named");
        refused(&problems, "is not a Bluetooth UUID");
        refused(&problems, "does not say which way its messages flow");
    }

    /// A service with nothing under it is a service no phone can do anything with, and a contract
    /// with no service is a contract with no door.
    #[test]
    fn a_service_with_nothing_under_it_and_a_contract_with_no_service_are_refused() {
        let mut spec = ble_composition();
        spec.network
            .as_mut()
            .unwrap()
            .ble
            .as_mut()
            .unwrap()
            .characteristics
            .clear();
        refused(
            &validate(&spec).expect_err("nothing under the service"),
            "states no `characteristics`",
        );

        let mut spec = ble_composition();
        spec.network.as_mut().unwrap().ble.as_mut().unwrap().service = None;
        refused(
            &validate(&spec).expect_err("no service"),
            "states no `service`",
        );
    }

    /// The UUID shape check: the spellings a phone accepts, and the ones it does not.
    #[test]
    fn a_bluetooth_uuid_is_a_short_or_a_128_bit_value() {
        for good in [
            "0x181A",
            "0X181A",
            "0x2A19",
            "5e660000-0000-4000-8000-000000000001",
            "0000180F-0000-1000-8000-00805F9B34FB",
        ] {
            assert!(is_ble_uuid(good), "{good} is a UUID");
        }
        for bad in [
            "not-a-uuid",
            "",
            "0x",
            "0x123456789",
            "5e660000-0000-4000-8000",
            "5e660000-0000-4000-8000-00000000000g",
            "5e6600000000400080000000000000001",
        ] {
            assert!(!is_ble_uuid(bad), "{bad} is not a UUID");
        }
    }

    #[test]
    fn the_description_survives_a_render_and_reparse() {
        // The prose is part of the spec, so rendering the composition writes it and reading it back yields
        // it again — the same round trip the structural fields take. Without this, a person's words would
        // be silently dropped the moment a scaffold re-rendered the file from the parsed spec.
        use crate::build::idf_projects::render_composition;
        let spec = parse_composition(&composition_file()).expect("the composition parses");
        let rendered = render_composition(&spec).expect("the composition renders");
        let again = parse_composition(&rendered).expect("the rendered composition parses");
        assert_eq!(
            spec.description, again.description,
            "the whole-application prose survives the render"
        );
        assert_eq!(
            spec.units[0].description, again.units[0].description,
            "a unit's prose survives the render"
        );
        assert_eq!(spec, again, "a render and reparse is the identity");
    }

    /// A design's `sdkconfig` lines survive a render and a reparse, so a re-scaffold writes them into
    /// `sdkconfig.defaults` instead of dropping them; and a design with no statement renders none at
    /// all, so every other composition stays byte-identical.
    #[test]
    fn the_sdkconfig_lines_survive_a_render_and_reparse() {
        use crate::build::idf_projects::render_composition;
        let mut spec = parse_composition(&composition_file()).expect("the composition parses");
        spec.board.sdkconfig = vec![
            "CONFIG_ESP32P4_SELECTS_REV_LESS_V3=y".to_string(),
            "CONFIG_ESP32P4_REV_MIN_100=y".to_string(),
        ];
        let rendered = render_composition(&spec).expect("the composition renders");
        assert!(
            rendered.contains("CONFIG_ESP32P4_REV_MIN_100=y"),
            "the design's own setting is written:\n{rendered}"
        );
        let again = parse_composition(&rendered).expect("the rendered composition parses");
        assert_eq!(
            spec.board.sdkconfig, again.board.sdkconfig,
            "the build facts survive the render"
        );

        // No statement, no key: the field is skipped rather than written empty.
        spec.board.sdkconfig.clear();
        let rendered = render_composition(&spec).expect("the composition renders");
        assert!(
            !rendered.contains("sdkconfig:"),
            "a design with no facts renders no key:\n{rendered}"
        );
    }

    #[test]
    fn the_description_is_not_read_by_validate() {
        // Prose is not a rule. A description that is nonsense — a bare colon, a URL, punctuation — is
        // accepted, because a rule over free text would be a rule over nothing. What is checked is the
        // structure; what the person *meant* is the person's to know.
        let mut spec = spec(PM25_METER);
        spec.description =
            "!!!: not: a: sentence, and not one this or any validator reads".to_string();
        spec.units[0].description = Some("...".to_string());
        validate(&spec).expect("prose is not what validate reads");
    }

    #[test]
    fn a_composition_without_a_description_still_parses() {
        // The field is additive and optional: the PM2.5 fixture predates it and must keep parsing, with
        // the absence read as an empty description rather than a failure.
        let spec = spec(PM25_METER);
        assert!(
            spec.description.is_empty(),
            "no description is an empty one"
        );
        assert!(
            spec.units.iter().all(|u| u.description.is_none()),
            "and no unit carries one either"
        );
    }

    #[test]
    fn the_composition_and_its_json_record_are_the_same_spec() {
        // The two forms are one composition: YAML is the source, JSON is the generated record the fill
        // reads back. This is the invariant that keeps them from drifting, not a coincidence.
        let from_text = parse_composition(&composition_file()).expect("the composition parses");
        let json = serde_json::to_string_pretty(&from_text).expect("the spec serializes");
        let from_json = parse_spec(&json).expect("the generated record parses");
        assert_eq!(from_text, from_json, "the two forms are one spec");
        // Serializing the record again changes nothing, which is what makes it *generated*.
        assert_eq!(json, serde_json::to_string_pretty(&from_json).unwrap());
    }

    #[test]
    fn a_spec_without_facets_serializes_exactly_as_it_did_before() {
        // The facet fields are additive: a composition that says nothing about them writes the same JSON
        // record it wrote before facets existed, so nothing downstream has to know they exist.
        let json = serde_json::to_string_pretty(&spec(PM25_METER)).unwrap();
        for absent in [
            "\"sleeps\"",
            "\"wake\"",
            "\"storage_role\"",
            "\"network_role\"",
            "\"power\": {",
            "\"storage\": {",
            "\"network\": {",
            "\"security\": {",
        ] {
            assert!(!json.contains(absent), "{absent} was written:\n{json}");
        }
    }

    #[test]
    fn a_json_answer_still_parses_as_a_composition() {
        // JSON is a subset of YAML, so the model's habit of answering in JSON keeps working — the fence
        // the JSON reader forgives is forgiven here too.
        let spec = parse_composition(&format!("```json\n{PM25_METER}\n```"))
            .expect("a fenced JSON answer is a composition");
        assert_eq!(spec.framework, ApplicationFramework::Actors);
        assert_eq!(spec.units.len(), 8);
    }

    #[test]
    fn a_scalar_that_looks_like_a_number_keeps_its_text_in_a_string_field() {
        // What YAML actually does here, pinned rather than assumed: a `String` field takes the scalar's
        // text, so `address: 0x69` and `address: "0x69"` are the same address. The canonical file quotes
        // it anyway — a quoted address means the same thing in every YAML parser, and it reads to a person
        // as text rather than as a number — but correctness does not depend on the quotes.
        for written in ["0x69", "\"0x69\""] {
            let text = format!(
                "framework: actors\nboard: {{chip: esp32s3}}\n\
                 resources:\n  - {{name: sps30, role: sensing.particulate, via: library, \
                 bus: i2c, address: {written}}}\nunits: []\nwiring: []\n"
            );
            let spec = parse_composition(&text)
                .unwrap_or_else(|e| panic!("`address: {written}` should parse: {e}"));
            assert_eq!(spec.resources[0].address, "0x69", "written as `{written}`");
        }
    }

    #[test]
    fn a_value_of_the_wrong_type_is_refused_with_a_location() {
        // The strictness that matters: every field is typed, so a value that is not that type is refused
        // *and names where* — rather than being coerced, or quietly dropped, in the record of what was
        // agreed.
        //
        // `on`/`off`/`yes`/`no` are the ones worth pinning: YAML 1.1 read them as booleans and a person
        // will write them meaning exactly that, but here they are the *strings* they look like — so
        // `sleeps: on` is an error rather than a silent `true`.
        let sleeping = |value: &str| {
            format!(
                "framework: actors\nboard: {{chip: esp32s3}}\n\
                 units:\n  - {{id: u, kind: actor, message: Tick, sleeps: {value}}}\nwiring: []\n"
            )
        };
        let budgeted = |value: &str| {
            format!(
                "framework: actors\nboard: {{chip: esp32s3}}\n\
                 units:\n  - {{id: u, kind: actor, message: Tick}}\npower: {{target_days: {value}}}\n\
                 wiring: []\n"
            )
        };
        for (text, field) in [
            (sleeping("on"), "sleeps"),
            (sleeping("yes"), "sleeps"),
            (sleeping("0x69"), "sleeps"),
            (budgeted("forever"), "target_days"),
            (budgeted("true"), "target_days"),
        ] {
            let err = parse_composition(&text)
                .expect_err("a value of the wrong type is refused rather than coerced");
            assert!(err.contains(field), "the refusal names the field: {err}");
            assert!(err.contains("line"), "and where it is: {err}");
        }
    }

    #[test]
    fn a_composition_that_is_not_syntactically_correct_is_refused_with_a_location() {
        // "Syntactically correct" is the requirement, so a file that does not parse is not a composition —
        // and the refusal names where, because that is what a person editing the file needs.
        let broken = "framework: actors\nboard: {chip: esp32s3\nunits: []\n";
        let err = parse_composition(broken).expect_err("a broken file is not a composition");
        assert!(
            err.contains("did not parse"),
            "the refusal names the parse: {err}"
        );
        assert!(err.contains("line"), "and where it is: {err}");
    }

    /// **The `resources` layer**: the devices an application declares, and the rule that a `uses`
    /// reaches one of them. The two halves of one idea — the set a person reviews is the set the
    /// application has — so every case here starts from the PM2.5 example with the board's own parts
    /// added to the block it already carries: the two drivers this application adds, then the screen,
    /// the panel and the gauge the board brings.
    mod resources {
        use super::*;

        /// The PM2.5 meter with the board's own parts added to its `resources` block, as a composition
        /// writes one. Both driver resources share their component's id, which is the rule: one device,
        /// one word. Each declared resource is then owned by the one actor that holds it — the board's
        /// parts by the actors that state them, the two drivers by `sampler` — because that is what a
        /// `uses` *is*.
        fn declared() -> String {
            let with_resources = PM25_METER.replace(
                r#""resources": ["#,
                r#""resources": [
                     { "name": "display", "role": "media.display", "via": "board" },
                     { "name": "touch_panel", "role": "media.touch", "via": "board",
                       "bus": "i2c_internal", "address": "0x38" },
                     { "name": "battery", "role": "power.battery", "via": "board" },"#,
            );
            assert_ne!(
                with_resources, PM25_METER,
                "the fixture has the block to add"
            );
            // Each declared resource has exactly one owner, so the actors that hold the board's parts
            // state it: the screen is the view's, the panel is touch's, the gauge is power's. (`sampler`
            // already owns `sps30` and `sht20`.) Ownership is what a `uses` is, not a separate field.
            let owned = with_resources
                .replace(
                    r#""state": "the LVGL screen""#,
                    r#""state": "the LVGL screen", "uses": ["display"]"#,
                )
                .replace(
                    r#""state": "menu and calibration""#,
                    r#""state": "menu and calibration", "uses": ["touch_panel"]"#,
                )
                .replace(
                    r#""state": "the battery gauge""#,
                    r#""state": "the battery gauge", "uses": ["battery"]"#,
                );
            assert_ne!(
                owned, with_resources,
                "the fixture has the actors to extend"
            );
            owned
        }

        /// The declared set with one fault written into it, at the point the fault belongs to — the same
        /// shape [`refusal`] uses, against the spec that has the block.
        fn rewritten(from: &str, to: &str) -> Vec<String> {
            refusal(&declared(), from, to)
        }

        #[test]
        fn the_declared_resources_are_the_devices_the_application_has() {
            let spec = spec(&declared());
            assert_eq!(spec.resources.len(), 5);
            validate(&spec).expect("a declared set validates");
            assert_eq!(
                spec.resource("sps30").expect("declared").roles,
                vec!["sensing.particulate".to_string()],
                "a driver's resource and its component carry one name, and the resource says what it is"
            );
        }

        /// A **multi-role** resource: one device (the SHT20), two capabilities. The spec carries both
        /// roles, the driver is one component found by name, and a `uses` of `sht20` reaches a device
        /// that answers two requirements at once — which is the whole of Phase 0.
        #[test]
        fn a_resource_may_name_several_roles() {
            let text = r#"
            {
              "framework": "actors",
              "board": { "chip": "esp32s3", "bsp": "m5stack_core_s3", "hal": "m5unified" },
              "resources": [
                { "name": "sht20", "roles": ["sensing.temperature", "sensing.humidity"],
                  "via": "library", "bus": "grove.a", "address": "0x40" }
              ],
              "units": [
                { "id": "sht20", "kind": "component", "role": "driver", "source": "stub",
                  "provides": "temperature and humidity", "bus": "i2c" },
                { "id": "sampler", "kind": "actor", "message": "Tick", "uses": ["sht20"],
                  "sends_to": ["view"] },
                { "id": "view", "kind": "actor", "message": "Report" }
              ],
              "wiring": ["sampler -> view"]
            }"#;
            let spec = parse_spec(text).expect("a multi-role resource parses");
            assert_eq!(
                spec.resource("sht20").expect("declared").roles,
                vec![
                    "sensing.temperature".to_string(),
                    "sensing.humidity".to_string()
                ],
                "one device, both capabilities"
            );
            validate(&spec).expect("a part that is two capabilities validates");

            // The scalar form is the same field, read as a one-element list — the back-compat sugar.
            let sugared = parse_spec(&text.replace(
                r#""roles": ["sensing.temperature", "sensing.humidity"]"#,
                r#""role": "sensing.temperature""#,
            ))
            .expect("the scalar `role` still parses");
            assert_eq!(
                sugared.resource("sht20").expect("declared").roles,
                vec!["sensing.temperature".to_string()],
                "`role: a` is sugar for `roles: [a]`"
            );

            // One bad name in the list is refused — per role, naming which one.
            let broken = parse_spec(&text.replace(r#""sensing.humidity""#, r#""sensing.humidty""#))
                .expect("the spec still parses; the typo is caught by validate, not the reader");
            let problems = validate(&broken).expect_err("a bad role in the list is refused");
            assert!(
                problems.iter().any(|p| p.contains("sensing.humidty")),
                "the typo is named: {problems:?}"
            );
        }

        #[test]
        fn a_unit_may_use_a_part_of_the_board_that_has_no_component() {
            // The rule the layer exists for: `display`, `touch_panel` and `battery` are the *board's* —
            // reached through the BSP, with no component of this project in between — and a unit names
            // them out of `resources`, exactly as it names a component. The fixture owns each one, so
            // this is also where ownership shows: the board part is what the actor's `uses` names.
            let spec = spec(&declared());
            validate(&spec).expect("a board part is reachable by name");
            let by_id = |id: &str| spec.units.iter().find(|u| u.id == id).expect(id);
            assert_eq!(by_id("view").uses, vec!["display".to_string()]);
            assert_eq!(by_id("power").uses, vec!["battery".to_string()]);
        }

        #[test]
        fn a_device_nobody_declared_is_refused() {
            // The refusal that makes "nothing invented" checkable: a unit cannot reach hardware this
            // application does not have, however plausible the part.
            let problems = rewritten(
                r#""uses": ["sps30", "sht20"]"#,
                r#""uses": ["sps30", "sht20", "bme680"]"#,
            );
            refused(&problems, "nor a resource it declares");
        }

        #[test]
        fn a_resource_role_the_vocabulary_does_not_know_is_refused() {
            // A capability path is the vocabulary's, so a name nobody named is a *misspelling* — the
            // same refusal a board gets, because the alternative is reading a typo as "no such device".
            let problems = rewritten(
                r#""role": "sensing.particulate", "via": "library""#,
                r#""role": "sensing.particles", "via": "library""#,
            );
            refused(&problems, "not one the vocabulary knows");
        }

        #[test]
        fn a_resource_that_does_not_say_how_it_is_reached_is_refused() {
            let problems = rewritten(
                r#"{ "name": "battery", "role": "power.battery", "via": "board" }"#,
                r#"{ "name": "battery", "role": "power.battery" }"#,
            );
            refused(&problems, "does not say how it is reached");
        }

        #[test]
        fn a_resource_declared_twice_is_refused() {
            // A name is what a `uses` resolves *by*, so two resources sharing one would make every
            // `uses` of it ambiguous.
            let problems = rewritten(
                r#"{ "name": "battery", "role": "power.battery", "via": "board" }"#,
                r#"{ "name": "display", "role": "power.battery", "via": "board" }"#,
            );
            refused(&problems, "is declared twice");
        }

        #[test]
        fn a_driver_resource_without_its_driver_component_is_refused() {
            // A part the application drives needs the component that drives it: the resource *is* its
            // driver's id, so a design that declares the device and forgets the driver has a hole in it.
            let problems = rewritten(
                r#""name": "sps30", "role": "sensing.particulate", "via": "library""#,
                r#""name": "sps30x", "role": "sensing.particulate", "via": "library""#,
            );
            refused(&problems, "no driver component of that name");
        }

        #[test]
        fn a_board_resource_shadowing_a_unit_is_refused() {
            // The word belongs to the board's part, and a `uses` resolves a unit *before* a resource — so
            // a unit of the same name would be reached instead of the part, silently.
            let problems = rewritten(
                r#"{ "name": "battery", "role": "power.battery", "via": "board" }"#,
                r#"{ "name": "rolling_average", "role": "power.battery", "via": "board" }"#,
            );
            refused(&problems, "also has a unit of that name");
        }

        #[test]
        fn a_driver_with_no_declared_resource_is_refused() {
            // A driver's bus and address live in a resource of its own name. Dropping that resource
            // leaves the driver reached by a `uses` but with nowhere its address is stated.
            let problems = rewritten(
                r#"        { "name": "sps30", "role": "sensing.particulate", "via": "library",
          "bus": "grove.a", "address": "0x69" },
"#,
                "",
            );
            refused(&problems, "is not declared as a resource");
        }

        #[test]
        fn a_resource_used_by_two_units_is_refused() {
            // Exclusivity, the rule that makes ownership checkable: a device is held in one actor's
            // state, so a second `uses` of it is *sharing* — and the model's answer is that the second
            // actor messages the owner instead.
            let problems = rewritten(
                r#""uses": ["rolling_average"], "sends_to": ["view"]"#,
                r#""uses": ["rolling_average", "sht20"], "sends_to": ["view"]"#,
            );
            refused(&problems, "is used by");
        }

        #[test]
        fn a_declared_resource_nobody_uses_is_refused() {
            // The other half: a device was selected to be driven, so *some* unit has to own it. Dropping
            // it from the only actor that used it leaves it declared for nothing.
            let problems = rewritten(
                r#""uses": ["sps30", "sht20"], "sends_to": ["air_quality"]"#,
                r#""uses": ["sps30"], "sends_to": ["air_quality"]"#,
            );
            refused(&problems, "is declared but no unit uses it");
        }

        #[test]
        fn a_shared_pure_library_component_is_still_allowed() {
            // The distinction the rule turns on: a *device* is owned, an *algorithm* is used. Two actors
            // that both reach the same `library` component share code, not hardware, so this stays legal
            // — `rolling_average` is not a resource, only a component.
            let shared = declared().replace(
                r#""uses": ["sps30", "sht20"], "sends_to": ["air_quality"]"#,
                r#""uses": ["sps30", "sht20", "rolling_average"], "sends_to": ["air_quality"]"#,
            );
            assert_ne!(shared, declared(), "the fixture has the actor to extend");
            validate(&spec(&shared)).expect("a library component is an algorithm, not a device");
        }
    }

    /// The **assigned composition** the Swift actor-assignment step writes — an `actors` spec with the
    /// driver components the declared resources imply. It is a fixture because it is the *contract*:
    /// the step is only allowed to emit this shape, so a spec it would produce has to validate here.
    fn assigned_composition() -> &'static str {
        r#"
        {
          "framework": "actors",
          "board": { "chip": "esp32s3", "bsp": "m5stack_core_s3", "hal": "m5unified" },
          "resources": [
            { "name": "display", "role": "media.display", "via": "board", "bus": "display" },
            { "name": "sps30", "role": "sensing.particulate", "via": "library", "bus": "i2c", "address": "0x69" }
          ],
          "units": [
            { "id": "sps30", "kind": "component", "role": "driver", "source": "stub", "provides": "sensing.particulate", "bus": "i2c" },
            { "id": "sampler", "kind": "actor", "message": "Tick", "state": "reads the sensor", "uses": ["sps30"], "sends_to": ["view"] },
            { "id": "view", "kind": "actor", "message": "Report", "uses": ["display"] }
          ],
          "wiring": ["sampler -> view"]
        }
        "#
    }

    /// The shape the Swift actor step writes — board, the resources and the drivers they imply, the
    /// actors that own them, and the edges "sends to" states — validates with no complaints. This is
    /// the seam the UI's live rules mirror: if the two ever disagree, this fixture is the one the core
    /// actually reads.
    #[test]
    fn the_actor_assignment_step_produces_a_valid_spec() {
        let spec = spec(assigned_composition());
        assert_eq!(spec.framework, ApplicationFramework::Actors);
        validate(&spec).expect("the assigned composition validates");

        let by_id = |id: &str| spec.units.iter().find(|u| u.id == id).expect(id);
        // The `library` resource *is* its driver's id — the rule the step builds the driver around.
        assert_eq!(by_id("sps30").kind, UnitKind::Component);
        assert_eq!(by_id("sps30").role, Some(ComponentRole::Driver));
        assert_eq!(by_id("sps30").source, Some(UnitSource::Stub));
        assert_eq!(by_id("sps30").bus.as_deref(), Some("i2c"));
        // The board's own part has no component of this project: the BSP reaches it.
        assert!(spec.units.iter().all(|u| u.id != "display"));
        // Ownership: each resource is `uses`-ed by exactly the one actor the step assigned it to.
        assert_eq!(by_id("sampler").uses, vec!["sps30".to_string()]);
        assert_eq!(by_id("view").uses, vec!["display".to_string()]);
        // "sends to" is the source of truth, and the wiring is its rendering.
        assert_eq!(spec.wiring, vec!["sampler -> view".to_string()]);
        // The address lives in the resource the driver is declared by, not in a block of its own.
        assert_eq!(spec.resource("sps30").expect("declared").address, "0x69");
    }
}
