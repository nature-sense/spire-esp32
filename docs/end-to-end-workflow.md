# From a composition to a running board

<!--
  The whole workflow, in order, in plain English: the two documents a person writes, the review that
  refuses them, the skeleton that is written for them, the prompt that is handed to a model, and the
  build that judges all of it.

  Every prompt quoted here is the string the code builds, not a paraphrase — the citation beside each
  one is the line it is built on, so a reader can check it. Every piece of generated C++ is what the
  skeleton emits for the worked example.

  The worked example is `sen66-reader` throughout: its `composition.spire`, its board entry
  (`waveshare-esp32-p4-wifi6`), and the tree it produced.
-->

This is the story of one application, from two text files to a firmware image. The application is a
SEN66 air-quality logger (`sen66-reader`); the two files are its **composition** and its **board
description**. Between them and the board there are five stages, and each stage exists because a
previous one, done by a model, went wrong in a way that cost a build.

The order is always the same:

| # | Stage | Who does it | Comes in | Goes out |
|---|---|---|---|---|
| 1 | **Read and review** | code | `composition.spire` + board entry | a design, or a list of what is wrong with it |
| 2 | **Skeleton** | code | the reviewed design + the board report | a project tree that builds, with empty unit bodies |
| 3 | **Plan the writing pass** | a model | a prompt built from the design and the library | a JSON list of steps |
| 4 | **Run the plan** | code | the steps | files written, but only inside the writable roots |
| 5 | **Verify, finalise, build** | code (+ model on failure) | the tree | a firmware image, or a bounded repair loop |

The tool calls its steps a **scaffold** and a **fill**, the gaps it leaves open **seams**, and the
directories a fill may write in **fill roots**. This page says **skeleton**, **writing pass**, **open
placeholder** and **writable roots** instead, and keeps the tool's own words only where it quotes them.

Three ideas hold the whole thing together, and everything below is them applied to a specific case.

1. **The composition says *what*, the board says *where*, and the code alone decides *how*.** A pin
   number appears in exactly one document on this machine (the board entry) and in exactly one
   generated file (the header that opens the bus).
2. **Anything that must be *exact* is written by code, not asked of a model.** Addresses, bus opens,
   spawn order, argument lists, build files. A model is asked only for behaviour: what a unit does
   with a message.
3. **A model's output is checked by code before anything is built.** The checks are cheap and named:
   the design rules, the board rules, the structural guard, the byte-compile.

## 1. The two documents

### 1.1 The board description — what is physically on the desk

A board is one YAML file in the machine's catalogue, at `~/.spire/<app>/boards/<id>.yaml`. The
`<id>` is what a composition names. This is the entry for the board `sen66-reader` runs on, abridged
to the blocks that matter here:

```yaml
id: waveshare-esp32-p4-wifi6
name: Waveshare ESP32-P4-WIFI6
os: esp-idf
chip: esp32p4
bsp: waveshare/esp32_p4_platform      # the board's support package, as ESP-IDF names it

realized:                             # what the board can do, and by which silicon
  radio:
    wifi:      { via: esp32c6 }
    bluetooth: { via: esp32c6 }
  timekeeping:
    rtc:       { via: esp32p4, source: rc }   # the P4's own low-power clock, on an internal RC

devices:                              # the parts this board carries
  audio: { role: media.audio, part: ES8311,  bus: i2c, address: "0x18" }
  sd:    { role: storage.sd,  part: microSD, bus: sd }

pins:                                 # the wires, by function
  i2c:   { sda: GPIO7, scl: GPIO8 }   # shared: the ES8311, and a camera module's SCCB
  audio: { dout: GPIO9, ws: GPIO10, din: GPIO11, sclk: GPIO12, mclk: GPIO13, amp_en: GPIO53 }
  sd:    { d0: GPIO39, d1: GPIO40, d2: GPIO41, d3: GPIO42, clk: GPIO43, cmd: GPIO44 }

companions:                           # the board is not one chip
  - chip: esp32c6
    role: radio
    link: { bus: sdio, pins: [GPIO14, GPIO15, GPIO16, GPIO17, GPIO18, GPIO19], control: GPIO54 }

library_hints: |
  Every I2C part shares the **single internal bus (GPIO7/8)**: the ES8311 at `0x18` and, when one is
  plugged in, the camera module's SCCB. … No external RTC part and no 32.768 kHz crystal. …
```

Four things in that file matter to the rest of the system, and none of them is in the composition:

- **`pins:`** — one named function (`i2c`, `sd`, …) and the GPIO numbers its wires land on. This is
  the only place `GPIO7` and `GPIO8` exist anywhere in the system.
- **`devices:`** — the parts fitted on the board, each with the address it answers at. This is what a
  design's new device is checked against: `0x6B` is free only because this file says `0x18` is taken.
- **`bsp:`** — the support package, written into the application's dependency manifest.
- **`library_hints:`** — prose from the board's author, handed to the model verbatim, because "no
  external RTC and no crystal" is a fact no schema holds. Its provenance is a **convention**, not a
  field: a factual line carries `# Source: <url | document>` above it, or `# CONFIRM from <source>`
  when it is unverified, and a line with neither is an unsourced assertion. The markers are YAML
  comments, so the loader neither checks nor refuses them — which is why the rule is stated where
  the hints are written (`docs/in-app-board-authoring.md`) and not enforced at load.

The board is authored in the app (`docs/in-app-board-authoring.md`); the rule that governs it is
simple: **a board states what someone has read off a schematic, and refuses to guess.** A pin that is
not known is absent, not plausible.

### 1.2 The composition — what the application *is*

`composition.spire` is a YAML file in the project's own root. It is the design, and it is written by a
person (or accepted from a model and then reviewed). Abridged — the real file's `messages:` block runs
to nine declarations and its `network:` block to six characteristics:

```yaml
description: |
  A SEN66 environmental logger. It reads particulate matter, temperature, humidity, VOC, NOx and CO2 on
  a fixed interval, streams the live reading over Bluetooth to a phone, and writes the readings to an SD
  card in recording sessions a phone can start and stop.
framework: actors
justification: a sensor on a timer, a BLE stream and an SD write — command/event driven at a human timescale

board:
  board: waveshare-esp32-p4-wifi6
  chip: esp32p4
  bsp: waveshare/esp32_p4_platform
  hal: bsp

resources:                            # the hardware the application needs, by capability
  - name: sen66
    roles: [sensing.particulate, sensing.temperature, sensing.humidity,
            sensing.voc, sensing.nox, sensing.co2]
    via: library                      # a driver this project has
    bus: i2c
    address: '0x6B'
  - name: sd_card
    roles: [storage.sd]
    via: library
    bus: sdmmc
  - name: radio
    roles: [radio.bluetooth]
    via: published                    # a managed dependency from the registry
    bus: sdio

messages:                             # the shared types; `sample` is the one this page quotes
  - id: tick
    fields:
      - { name: timestamp, type: unsigned long long, description: unix milliseconds }
      - { name: time_valid, type: bool, description: whether the clock has been set since power-up }
    description: time to read — the clock's own fire, carrying the time it read.
  - id: sample
    fields:
      - { name: pm2_5, type: float, description: PM2.5, in µg/m³ }
      - { name: co2, type: unsigned, description: CO2, in ppm }
      # … seven more fields
    description: one reading — the nine values the part returns together, stamped by the clock.

units:
  - id: sen66                          # a component: framework-agnostic
    kind: component
    role: driver
    source: existing                   # the library already carries it
    provides: the Sensirion SEN66 — PM1.0/2.5/4.0/10, temperature, humidity, VOC and NOx indexes, and CO2
    bus: i2c
  - id: clock                          # an actor: a message, state, and the refs it sends to
    kind: actor
    description: 'The clock: it keeps the wall time itself and fires on the read interval …'
    message: clock_inbox
    state: the base time, the last fire and whether the clock has been set
    sends_to: [sensor]
    sleeps: true
    wake: timer@1s
  - id: sensor
    kind: actor
    description: 'The sensor: it owns the SEN66. A `Tick` makes it read the nine values …'
    uses: [sen66]
    message: sensor_inbox
    state: the SEN66 and the last reading
    sends_to: [storage, hub]
  # … `hub` and `storage`, which send back to each other and to the clock

wiring:                               # every edge, by unit id
  - clock -> sensor
  - sensor -> storage
  - hub -> clock
  - hub -> sensor
  - hub -> storage
  - sensor -> hub
  - storage -> hub

storage:
  medium: sd
network:
  transport: ble
  ble:
    service: { uuid: 5e660000-0000-4000-8000-000000000001, name: sen66-remote }
    characteristics:
      - { name: sample, uuid: 5e660000-0000-4000-8000-000000000010, direction: notify,
          messages: [sample] }
      # … five more
```

Two things about this file are worth saying plainly, because they explain most of what follows.

- **It names a bus, never a pin.** `bus: i2c` is a *function* of the board. `GPIO7` is the board's
  answer to "which wires is `i2c`". Keeping them apart is what lets the same composition run on two
  boards.
- **It describes the hardware's *role*, not its C++.** `uses: [sen66]` says a unit drives the SEN66;
  what the driver's constructor takes, and how the bus is opened, is decided later by code from
  headers and board data.

### 1.3 Which fact lives where

| Fact | Written in | Read by | Never written anywhere else |
|---|---|---|---|
| which GPIO is `sda` | board `pins:` | the skeleton | `main/board.hpp` — generated, in one place |
| a device's I²C address | composition `resources:` | the review; the skeleton | `main/board.hpp`, as `board::kSen66Address` |
| a storage mount point | code (`/sdcard`) | the skeleton | `main/board.hpp`, as `board::kSdCardMountPoint` |
| how a bus is opened | nobody — it is code | the skeleton writes it | `main/board.hpp`, as `board::open_sen66()` |
| which units exist, and how they are wired | composition `units:` / `wiring:` | the skeleton | `main/main.cpp`, as `scheduler.spawn<…>` |
| what a unit *does* with a message | **the writing pass** (the model) | the compiler | `components/<unit>/src/<unit>.cpp` |
| the library's API | the library's headers | the model, quoted in the prompt | `idf/components/*/include/*.hpp` |

## 2. Stage one: read and review — nothing is written yet

Review is the cheapest stage and the only one a person sees before any code exists. It is two passes:
the composition against **itself** (`application_spec::validate`) and the composition against **the
board** (`board_compat::check_spec`).

### 2.1 Reading the file

`parse_composition` (`application_spec.rs:713`) is strict `serde_yaml`, with one forgiveness: a
fence-wrapped answer is unwrapped first, because a model that returns YAML in a fence has still
returned YAML. Everything else is refused with the line and column:

> the composition did not parse: {e}. It is YAML of the form {framework, board, units, wiring} — see
> `composition.spire` in the project, and note that kinds, roles and sources are lowercase (`actors`,
> `component`, `driver`, `stub`).

The reason a *file* is the source of truth rather than a wizard's value is stated in the code and worth
repeating: a composition that does not parse must never be generated from.

### 2.2 The design rules — `validate`

Seven numbered rules (`application_spec.rs:737`, rules 1–7 at `:748`, `:785`, `:816`, `:1027`,
`:1104`, `:1128`, `:1200`), plus one for an empty spec. They return **every** problem at once, on the
principle that a spec is repaired in one pass: six rounds of one-rule-at-a-time is how a review becomes
a conversation.

| # | Rule | In plain English | What breaking it costs |
|---|---|---|---|
| 0 | units exist | an application is a composition | nothing to build |
| 1 | one framework, one unit per id | an `actors` app has no stages; two units cannot share an id | `unit(id)` answers with the first, so the second silently vanishes |
| 2 | every actor states its message; every stage a port | `spire::Actor` is templated on the message | the C++ cannot name the type |
| 3 | message declarations hold together | one id; a set is kinds, a type is fields; one C++ name means one thing | a `struct` and a `variant` alias collide at compile |
| 4 | a component is framework-agnostic, and its role decides what it carries | a `driver` states a bus; a `library` states none; `published` names its registry component | "a bus here would be a contract that lies" |
| 5 | every driver is declared as a resource | a driver's bus and address live in one `resources:` entry of its own name | a device reached by `uses` with nowhere its address is written down |
| 6 | nothing invented and unused | every unit is reachable from wiring, `sends_to` or `uses` | "an invented unit nobody uses is either a mistake or work that belongs to another spec" |
| 7 | the resources hold together | names are identifiers, roles are in the vocabulary, `via` is stated, no two parts on one address | a typo reads as a new capability; two devices answer at one address |

Rule 7 is the one that catches most mistakes, because it is the rule that asks the *design* to agree
with the *world*. Three of its refusals, quoted, because each names a real class of bug:

> the resource 'sen66' claims the capability 'sensing.particle', which is not one the vocabulary knows
> — a role is a capability path (`sensing.particulate`, `timekeeping.rtc`), and one nobody named is a
> typo rather than a new thing

> the resources 'sen66' and 'other' are both on 'i2c' at address 0x6B — one address is one device, so
> the two cannot both be reached

> the driver 'sen66' is not declared as a resource — a driver's bus and address live in a `resources`
> entry of its own name (`via: library`/`published`), which is the one place they are stated

### 2.3 The board rules — `board_compat::check_spec`

`check_spec` (`board_compat.rs:531`) reads `spec.board.board`, loads that board from the machine's
catalogue, and hands the design to the pure `check` (`:562`). Three answers, deliberately different:

- **no board named, but resources declared** → a problem, because a resource is resolved *against* a
  board and here there is nothing to resolve it against;
- **a board named that this machine's catalogue does not hold** → `resolved: false` and a note, and
  **no problem**: the catalogue is a fact about this machine, not about the design, and "refusing a
  design for what a machine lacks is how a check becomes noise";
- **a board that resolves** → the rules, whose two answers are *what does not hold* and *what the
  wiring would be*.

The rules themselves, one per resource:

| `via` | What must hold | The refusal, quoted |
|---|---|---|
| `board` | the board realizes or fits every role the resource claims | the board 'X' neither realizes nor fits … A part of the board is one the board has |
| `library` / `published` | the bus exists on this board | the resource 'sen66' is reached on 'i2c', but the board 'X' wires no such bus — its buses are … A bus the board does not have is not a pin choice: it is a part that is not there |
| `library` / `published` | its address is not already taken by a fitted part | two parts answering {fitted} cannot both be reached |

plus the collision the board cannot see, because neither part is fitted on it: two resources on one bus
at one address.

**A resolved resource becomes wiring.** For every resource that passes, the report gains an entry —
this is the `sen66-reader` one, and it is the entire input to the bus that the skeleton later emits:

```
ResourceWiring {
    resource: "sen66",
    roles:    ["sensing.particulate", …],
    via:      "library",
    bus:      "i2c",                      // the board's `pins:` function
    pins:     "sda=GPIO7, scl=GPIO8",     // for a person to read
    signals:  [PinSignal { signal: "sda", pin: "GPIO7" },
               PinSignal { signal: "scl", pin: "GPIO8" }],   // for code to write
    address:  "0x6B",
}
```

The two fields `pins` and `signals` are the same fact in two structures on purpose: `pins` is one line a
review screen can show, `signals` is per-wire because **`sda` and `scl` cannot be swapped**, and a
consumer that has to split a string will eventually split it wrong.

### 2.4 What a review looks like when it passes

For `sen66-reader` against `waveshare-esp32-p4-wifi6`, the report resolves three of its resources and
says nothing about the fourth:

| resource | via | bus | pins | address | becomes |
|---|---|---|---|---|---|
| `sen66` | library | `i2c` | `sda=GPIO7, scl=GPIO8` | `0x6B` | `board::open_sen66()` |
| `sd_card` | library | `sd` | `d0=GPIO39, …` | — (a medium) | `board::kSdCardMountPoint` |
| `radio` | published | `sdio` | `GPIO14, …` | — | a manifest entry (`espressif/esp_hosted`) |
| `ble` | — | — | — | — | nothing: a library component, not a device |

Three of those four outcomes are *different code paths*, and which one a resource takes is decided by
two facts only: whether it has an address, and whether it is a driver the library already carries.

## 3. Stage two: the skeleton — a tree that compiles, with nothing in it yet

### 3.1 The application this skeleton assembles

Before the skeleton's files can make sense, here is the structure of the thing they build. `sen66-reader`
is an ordinary ESP-IDF project whose sources fall into two trees, and every file the skeleton writes is
one of those two kinds:

- **`main/`** — the entry point (`main/main.cpp`) and the board facts (`main/board.hpp`). This is the
  wiring: which units exist, how each is started, and the idle loop that keeps the process alive.
- **`components/`** — one component per unit (`clock`, `sensor`, `hub`, `storage`), plus one shared
  `messages` component. Each unit is its own ESP-IDF component: a `CMakeLists.txt`, a header, a source
  file, and a host test that runs on this machine.

The units are **actors**, from the `actors` component the library ships (`idf/components/actors`). The
runtime is five small objects, and everything else is arrangement:

| Object | What it is | The line that matters |
|---|---|---|
| `spire::Actor<Message>` | a unit's base class | a subclass implements `on_message`, and `init()`/`shutdown()` only if it has something to set up or let go (`actor.hpp`) |
| `spire::Mailbox` | one actor's inbox — a FreeRTOS queue, nothing else | created at `spawn`, closed at `stop` (`mailbox.hpp`) |
| `spire::ActorRef<Message>` | the address a sender posts to | typed by the **message**, not the actor, so `ref.send(msg)` is the whole of sending (`actor_ref.hpp`) |
| `spire::Registry` | name → mailbox, so a peer can be found by name | `registry.get<messages::SensorInbox>("sensor")`, type-checked so a name never resolves as the wrong message (`registry.hpp`) |
| `spire::Scheduler` | owns the actors, so it owns the thing that must be stopped | `spawn` … then `start()`, the only moment anything runs (`scheduler.hpp`) |

**A unit, concretely.** `clock` is a component whose header declares
`class Clock final : public spire::Actor<messages::ClockInbox>`
(`components/clock/include/clock.hpp`). `ClockInbox` is a
`std::variant<Tick, SetTime, SetInterval>` in the shared `messages` component — one actor, one message
type, several message kinds, and every message is a plain, trivially-copyable value, because it is
copied into a queue. The constructor takes what the unit needs, and `init()` resolves the peers it sends
to:

```cpp
bool Clock::init() {
    sensor_ = registry_.get<messages::SensorInbox>("sensor");
    return sensor_.valid();  // a name that does not resolve is an invalid ref; init() returning false refuses the start
}
```

`on_message` is where the work happens, on the actor's own task: a `Tick` is forwarded to `sensor_` as a
fresh `Tick` carrying the current time.

**How a mailbox is made and wired.** `spawn` does three things at once (`scheduler.hpp`): it constructs
the actor from the arguments after the name and task settings, creates the actor's mailbox (a FreeRTOS
queue sized to `Message` and the actor's `mailbox_depth`), and registers the name in the scheduler's
registry. The ref it returns is the only handle to that mailbox, and the actor keeps one for itself as
`self()`. Wiring is then two mechanisms, split by whether an edge can be built at all:

- an actor that **cannot reach itself** is handed its peers' refs as constructor arguments, because a
  ref is a valid argument once the peer exists — so a receiver is spawned before its sender;
- an actor that **can reach itself** (the design's cycles) cannot be built either way — one member of a
  cycle is always constructed first — so it is handed the registry instead and resolves its peers by
  name in `init()`, the one moment every actor exists at once.

`sen66-reader` is the second case in full: its four units form one strongly-connected web (three cycles,
`idf_projects.rs:3344`), so `main/main.cpp` passes `*scheduler.registry()` to every actor, and the only
other constructor arguments are the device handles — `sen66_handle` and the SD mount point. That is the
order the spawns come in, too: cycle members first (they need nothing from anyone), then the rest in
dependency order.

**How actors are started.** `spawn` starts nothing. Until `Scheduler::start()` no task exists, and a
message posted early waits in the queue. `start()` walks the actors in spawn order and, for each, calls
`init()` on the caller's task and then creates the task; if any one refuses — `init()` returns false, or
FreeRTOS cannot give it a task — everything already started is stopped in reverse and `start()` returns
false (`src/scheduler.cpp`). Once running, each actor owns its own FreeRTOS task whose loop is a bounded
receive from its mailbox (50 ms) followed by a call to `on_message`. `app_main` then idles forever,
because returning stops the scheduler and closes every mailbox.

The board facts have **no `.cpp`**. The board is described entirely in `main/board.hpp`, a header-only
component: the addresses and mount points are constants, and each bus open is an `inline` function in
that header (`board::open_sen66()`, emitted by `board_open_block` at `idf_projects.rs:1088`). A separate
`board.cpp` would be a second translation unit for code that is a dozen lines and safe to inline, so
there is not one — which is why the whole "where do the pins live" story comes down to one file.

### 3.2 The call chain

1. The coordinator sends `ScaffoldBuildConfig` with the structure, the platforms, the library, and the
   **application spec** (the reviewed design).
2. `IdfBuildModule` resolves the board — `crate::build::board_compat::check_spec` — once
   (`idf.rs:408`). It is resolved here, not inside the skeleton, because "reading the board catalogue
   is a decision for the flow that owns the design".
3. `scaffold_for` (`idf.rs:440`) dispatches on the structure and calls
   `application_scaffold_with_board` (`idf_projects.rs:494`) with both the design and the report.
4. Every produced file is written to disk; each one carries a `structural` flag, and the flags become
   the `structural_files` list the writing pass's guard enforces later.

The signature is worth seeing, because its last two arguments are the whole design:

```rust
pub fn application_scaffold_with_board(
    project_name: &str,
    platforms: &[String],
    library: &str,
    application: Option<&ApplicationSpec>,   // the reviewed design
    board: Option<&BoardReport>,             // the board's answer to it
) -> Result<ScaffoldOutput, String>
```

`board: None` is not a failure — it is a skeleton built without the catalogue in hand, which keeps
every placeholder a marked `TODO` instead of inventing a pin. It is `None` rather than "resolve it here" on
purpose: the skeleton is a pure transcription of a design, and a test that had to read `~/.spire` to
know what it emits would be testing the machine rather than the skeleton.

### 3.3 What is written, and who may change it afterwards

For `sen66-reader` (structure `IdfApplication`, framework `actors`, four actor units, two library
drivers):

| Path | Written by the skeleton | Structural? |
|---|---|---|
| `CMakeLists.txt` | project skeleton: `SPIRE_PROJECT_STRUCTURE`, `SPIRE_APPLICATION_FRAMEWORK actors`, `SPIRE_LIBRARY_DIR` | yes |
| `sdkconfig.defaults` | template + `CONFIG_IDF_TARGET="esp32p4"` | yes |
| `main/CMakeLists.txt` | `GLOB_RECURSE` over `main/*.cpp`, `REQUIRES actors toolkit messages clock sensor hub storage sen66 sd_card ble` | yes |
| `main/idf_component.yml` | the managed dependencies: the BSP, and every `published` component | yes |
| `main/board.hpp` | addresses, mount point, and the **bus opens** | yes |
| `main/main.cpp` | the wiring: includes, board facts, every `spawn` | **no** — the product file |
| `components/messages/include/messages.hpp` | the message types of the design | no |
| `components/<unit>/include/<unit>.hpp` | the class, with its constructor's parameters | no |
| `components/<unit>/src/<unit>.cpp` | `TODO` stubs | no |
| `components/<unit>/test/<unit>_test.cpp` | the host test, already wired to a recording double | no |
| `components/<unit>/CMakeLists.txt` | `REQUIRES`, and both the component and its host test | yes |
| `SPIRE.application.json` | the reviewed decomposition, as a record | yes |
| `composition.spire` | the design, re-rendered **unless the tree already carried one** | yes |
| `README.md` | orientation | yes |

Two entries in that table decided the whole architecture of the writing pass:

- **`main/main.cpp` is deliberately *not* structural.** The first live run locked it, the model's plan
  was executed, every write was refused with "a locked structural file", and the skeleton could never
  become an application. It is the product, so the product file must be writable.
- **`main/board.hpp` is structural, and it is where the pins live.** A model may read it; it may not
  write it.

`fill_roots` is `["main", "components"]` (`idf_projects.rs:696`), and the guard treats everything else
as off-limits. An empty list would mean the opposite of what it reads as — "everything is writable" —
which is why it is stated rather than left out.

### 3.4 `main/board.hpp` — the addresses, and the buses opened

This is the file the whole "where" story comes down to. For `sen66-reader` the skeleton emits it from
the report in §2.3 (comments abridged where marked; the code is verbatim):

```cpp
// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense
//
// **The board facts** — where each device this application declares sits, the address it
// answers at, and where a storage medium mounts. Written by the scaffold from the reviewed
// `composition.spire`, so there is one place a device's address is stated and `main/main.cpp`
// reads it from here rather than inventing a second one.
// …

#pragma once

#include <cstdint>

#include <driver/gpio.h>
#include <driver/i2c_master.h>
#include <esp_log.h>

#include <sd_card.hpp>
#include <sen66.hpp>

namespace board {

// `sen66` — sensing.particulate, sensing.temperature, sensing.humidity, sensing.voc, sensing.nox, sensing.co2, on `i2c`.
constexpr std::uint8_t kSen66Address = 0x6B;

// `sd_card` — storage.sd, on `sdmmc`. A storage medium: it is reached through this mount point, not a bus handle.
constexpr const char* kSdCardMountPoint = "/sdcard";

namespace detail {

/// The log tag, and the rate every opened bus runs at: 100 kHz, standard mode — the clock an
/// I²C part is guaranteed to answer at, and the one a board may be wired for.
inline constexpr const char* kTag = "board";
inline constexpr std::uint32_t kI2cClockHz = 100000;

/// The board's `i2c` bus — sda=GPIO7, scl=GPIO8 — opened on the first call to an opener below.
///
/// The port is `I2C_NUM_0` by this scaffold's convention, and it is the one line worth
/// checking against the schematic: a board's catalogue entry states its **pins**, not its
/// peripheral instances, so the buses are numbered in the order the composition names them.
/// A board whose wiring needs another instance changes the number here.
inline i2c_master_bus_handle_t i2c_bus() {
    static i2c_master_bus_handle_t bus = nullptr;
    if (bus != nullptr) {
        return bus;
    }
    i2c_master_bus_config_t config = {};
    config.i2c_port = I2C_NUM_0;
    config.sda_io_num = static_cast<gpio_num_t>(7);
    config.scl_io_num = static_cast<gpio_num_t>(8);
    config.clk_source = I2C_CLK_SRC_DEFAULT;
    config.glitch_ignore_cnt = 7;
    config.flags.enable_internal_pullup = true;
    if (i2c_new_master_bus(&config, &bus) != ESP_OK) {
        ESP_LOGE(kTag, "`i2c` (sda=GPIO7, scl=GPIO8) could not be opened");
    }
    return bus;
}
}  // namespace detail

/// `sen66` — `Sen66`'s `i2c` bus opened, and the part added at 0x6B.
///
/// The handle this returns is what a driver's constructor takes, so `main/main.cpp` is
/// handed an **open** device rather than a placeholder. A null handle is a bus that did not
/// open — `detail::i2c_bus` logs why.
inline sen66::BusHandle open_sen66() {
    i2c_device_config_t config = {};
    config.dev_addr_length = I2C_ADDR_BIT_LEN_7;
    config.device_address = kSen66Address;
    config.scl_speed_hz = detail::kI2cClockHz;
    i2c_master_dev_handle_t device = nullptr;
    if (i2c_master_bus_add_device(detail::i2c_bus(), &config, &device) != ESP_OK) {
        ESP_LOGE(detail::kTag, "`sen66` could not be added to `i2c` at 0x6B");
    }
    return device;
}

}  // namespace board
```

Read it in three parts:

1. **The constants.** `kSen66Address` is the composition's `0x6B`; `kSdCardMountPoint` is the mount
   point the medium is handed instead of a bus handle. An address is the *application's*, not a
   driver's — a driver is handed an open handle and knows no address — so this is the one place it is
   written.
2. **`detail::i2c_bus()`.** The pins from the board entry, and **one bus per function**: the handle is
   a `static` opened on the first call, so a second device on `i2c` shares `I2C_NUM_0` instead of
   `i2c_new_master_bus` failing on a port already in use. Everything in the block is idempotent by
   construction.
3. **`board::open_sen66()`.** The device added to that bus at `kSen66Address`, returning the
   `sen66::BusHandle` the driver's constructor wants. A bus that will not open leaves a null handle and
   **logs why** — the same empty handle a placeholder was, but with the reason in the log rather than
   implied.

Two devices are deliberately **absent** from the opens, and the exclusions are the rules:

| device | why no `open_…` |
|---|---|
| `sd_card` | a storage medium is reached through a **mount point**; there is no `sd_card::BusHandle` to return |
| `radio` | `via: published` — a managed dependency has no header of ours to include and no `BusHandle` of ours to return |

And the fallback, when the board's entry states no pins at all: the file keeps a `TODO` and a
value-initialised placeholder instead, which `unopened_bus_seams` reports *after* the writing pass.
A `TODO` is honest; a guessed pin is a bus that silently answers nothing.

### 3.5 `main/main.cpp` — the wiring, transcribed

`application_main` (`idf_projects.rs:722`) replaces the template's empty `app_main` with the design's
wiring. Four rules decide every line of it:

- **a receiver before its sender**, because a ref is only an argument once the actor it points at
  exists;
- **an actor on a cycle takes the registry** (`*scheduler.registry()`) and resolves its peers by name in
  `init()`, because no argument order can hand two actors each other's refs;
- **the constructor's parameters, in order** — the same `sends_to`, `uses` and devices the header was
  written from, so the two cannot disagree;
- **a device's handle comes from `main/board.hpp`**, never from a literal.

`sen66-reader`, with the board resolved (head comment abridged; `#include`s and code verbatim):

```cpp
// … the template's own comment block: what belongs in this file, and why the spawns are not a decision

#include <esp_log.h>

#include <scheduler.hpp>

#include <messages.hpp>
#include <clock.hpp>
#include <sensor.hpp>
#include <hub.hpp>
#include <storage.hpp>

#include <sen66.hpp>
#include <sd_card.hpp>

#include "board.hpp"

#include <freertos/FreeRTOS.h>
#include <freertos/task.h>


namespace {
constexpr const char* kTag = "sen66-reader";
}  // namespace

extern "C" void app_main() {
    // **The board facts.** `main/board.hpp` states where each part sits, the address it
    // answers at, and — where this board's catalogue entry states the bus's pins — opens
    // that bus and adds the part at its address. Each handle below is what those opens
    // returned, and the `spawn` calls take them in this order.
    //
    const sen66::BusHandle sen66_handle = board::open_sen66();  // `sen66` — `i2c` opened, the part added at 0x6B
    const char* sd_card_mount_point = board::kSdCardMountPoint;  // `sd_card` — the mount point its driver mounts at

    // **The units.** A receiver is spawned before its sender, because a ref is only an argument
    // once the actor it points at exists; an actor on a **cycle** cannot be handed one at all, so
    // it takes the scheduler's registry and resolves its peers by name in `init()`, when every
    // spawn has happened.
    spire::Scheduler scheduler;
    scheduler.spawn<messages::ClockInbox, clock_unit::Clock>("clock", 4096, 5, tskNO_AFFINITY, *scheduler.registry());
    scheduler.spawn<messages::SensorInbox, sensor::Sensor>("sensor", 4096, 5, tskNO_AFFINITY, *scheduler.registry(), sen66_handle);
    scheduler.spawn<messages::HubInbox, hub::Hub>("hub", 4096, 5, tskNO_AFFINITY, *scheduler.registry());
    scheduler.spawn<messages::StorageInbox, storage::Storage>("storage", 4096, 5, tskNO_AFFINITY, *scheduler.registry(), sd_card_mount_point);

    if (!scheduler.start()) {
        ESP_LOGE(kTag, "a unit refused to start (see the init() that returned false)");
        return;
    }

    // The units run on their own tasks. `app_main` must not return: the scheduler that owns them is
    // stopped, and their mailboxes closed, when it does.
    for (;;) {
        vTaskDelay(pdMS_TO_TICKS(1000));
    }
}
```

Three things to notice, because all three are failures a model made when it wrote this file by hand:

1. **`*scheduler.registry()` on all four units**, and there are four because this design has a cycle:
   `hub -> sensor` and `sensor -> hub`. Every unit is on it, so every unit resolves by name in `init()`.
2. **`sen66_handle`, not `sen66::BusHandle sen66_handle{}`.** The handle is the return of the open in
   `board.hpp`. A value-initialised placeholder is what the skeleton writes **only** when it could not
   open the bus — and a kept placeholder is a device that answers nothing: constructed, spawned, started,
   and every read returns nothing, with nothing in the build saying a word.
3. **`sd_card_mount_point` is a `const char*` read from `board.hpp`**, because a medium is handed a
   mount point. There is no `sd_card::BusHandle`, and no bus is opened for it.

The argument lists are the entire reason this file is generated rather than written. The live run's
record is three disagreements in five files — a namespace renamed (`sen66_clock`), a peer ref taken by
`&&`, and a registry passed to one actor but not to the peer that resolves it — and every one of them
is a *disagreement between files*, which a repair loop that rewrites one file at a time cannot
converge on. Written here, a header's constructor and its one call site are decided together.

> The `sen66-reader` checkout on this machine was generated before the opens existed: its
> `main/board.hpp` still carries the `TODO`, and its `main.cpp` still says
> `sen66::BusHandle sen66_handle{};`. That is the "before" this emitter was written for — see §7.

### 3.6 `components/<unit>/` — the structure, and an empty body

Each unit gets a directory of its own, because its message, its state and its task are a module
boundary rather than a corner of `main/`. The build file is structural and already complete:

```cmake
set(SPIRE_COMPONENT_KIND actor)

# Every source in `src/` is compiled, so a file added to this component needs no build change — an
# actor whose task and board handling outgrow its header simply gains one.
file(GLOB_RECURSE SPIRE_ACTOR_SOURCES "${CMAKE_CURRENT_LIST_DIR}/src/*.cpp")

idf_component_register(
    SRCS ${SPIRE_ACTOR_SOURCES}
    INCLUDE_DIRS "include"
    REQUIRES actors messages)
```

`REQUIRES` is the design, transcribed: `actors` for the framework, `messages` for the shared types,
and every library component this actor wraps. `GLOB_RECURSE` is there so a writing pass that needs a
second source file does not need a build change — and cannot make one, because this file is locked.

What the writing pass then writes is the class. This is `sensor` **after** the writing pass (the
constructor is the skeleton's, transcribed from `uses: [sen66]` and the cycle):

```cpp
#pragma once
#include <optional>

#include <actor.hpp>
#include <registry.hpp>
#include <sen66.hpp>

#include <messages.hpp>

namespace sensor {

class Sensor final : public spire::Actor<messages::SensorInbox> {
public:
    Sensor(const spire::Registry& registry, sen66::BusHandle handle);
    ~Sensor() override;

    bool init();

protected:
    void on_message(const messages::SensorInbox& message) override;

private:
    const spire::Registry& registry_;
    std::optional<sen66::Sen66> sen66_;   // a driver is non-copyable: optional, never a plain member
    sen66::Reading last_{};
    bool sensing_ = false;

    ActorRef<messages::HubInbox> hub_;
    ActorRef<messages::StorageInbox> storage_;
};

}  // namespace sensor
```

Three details in that header are rules, not style:

- **`std::optional<sen66::Sen66>`**, because a driver is non-copyable and cannot be moved into the
  actor after construction — it is `emplace(handle)`d in `init()`.
- **the handle is a constructor argument**, and the class **knows no address**: the bus and the address
  belong to `main/`.
- **`init()` resolves peers by name**, because the registry is what a cycle breaks.

And beside it, a host test that runs on this machine — the framework's **fake** FreeRTOS underneath, so
no board and no chip is needed:

```cpp
/// The peer `sensor`, as a **recording double**: the message the design gives that peer, and a count
/// of what arrives. The real component is elsewhere; nothing about it belongs in this actor's test.
```

The skeleton's own case is the one every unfilled actor passes: the peers are spawned first as doubles,
this actor is constructed with their refs, it starts, and its mailbox takes the message the design
named. **Nothing is claimed about what it does with one** — that is the writing pass's, and its cases are
written below that line.

### 3.7 The skeleton's rules, collected

1. **Transcribe, never invent.** Spawn order, argument lists, `REQUIRES`, message types, addresses — all
   are read off the design and the board. There is no heuristic in this file that produces a pin.
2. **One fact, one place.** `0x6B` is written once (in `board.hpp`) and referenced everywhere else;
   the pins are written once (in `detail::i2c_bus()`); the mount point once.
3. **One bus per function.** A second device on `i2c` adds to the bus the first one opened.
4. **A device the skeleton cannot close stays a named `TODO`.** No plausible pin, no guessed address.
5. **The build files are locked; the product file is not.** `main/main.cpp` and everything inside
   `components/<unit>/` except its `CMakeLists.txt` belongs to the writing pass.
6. **A composition the tree already carries is not re-rendered.** A comment a person left in it is the
   one thing the rendering cannot carry, so writing it again could only lose something.
7. **The tree builds before it does anything.** Every stub is a complete translation unit: unfilled
   units construct, spawn and start, and read nothing. A skeleton that does not compile cannot be
   written into, because nothing in the loop can tell its own mistake from the skeleton's.

## 4. Stage three: the plan — one prompt, built from the design

The writing pass is a **planning** round trip: a model is asked for a JSON list of steps, and nothing is
written until a real plan comes back ("ATOMIC + FATAL: every failure path returns Err, so the caller
writes nothing to disk unless a real plan was produced"). There is no client-side timeout on it — the
LLM actor owns that budget — because a 90-second deadline here once aborted perfectly good responses
and reported "LLM unavailable".

### 4.1 Where every part of the prompt comes from

The planning leg of `ProjectCreationActor` builds it (`project_creation.rs:817`–`:1048`) out of five sources:

| Source | Where it is read from | What it contributes |
|---|---|---|
| the skeleton spec | `ScaffoldSpec` | the structure contract: locked files, writable roots, dependency manifest, platforms |
| the design | the `ApplicationSpec` handed in, or `composition.spire` **read back from the tree** | the framework block, the composition block, the composition rules |
| the library | the library root on disk | `SPIRE.md` (its hints) and every header the design's components ship |
| the skeleton templates | code | ROLE, TASK, FORMAT, RULES |
| — | — | EXAMPLES: empty today, and therefore absent (see below) |

One detail in that table is a rule: when nothing was handed in, the design is read from
`composition.spire` **in the tree**, and the JSON record is re-synced to it — "the file a person edits
decides, and the record never goes on describing a design that was replaced". A composition that is
there and does not parse is **refused**, not planned around.

### 4.2 The structure: R-C-T-F-R-E

Six headings, in this order, one job each:

```
ROLE          who the model is in this round trip, and the one fact that bounds it
TASK          the goal, and where "how" and "with what" are answered
FORMAT        what an answer looks like
CONTEXT       the locked structure, the framework, the design, the headers, the library's hints
RULES         what may be touched, and how a plan is kept whole
EXAMPLES      a worked file (absent until the corpus lands)
```

and one trailing line: `Project: name=sen66-reader, root=/…, goal=…`.

The headings are structural on purpose. Before this, the prompt was one long block of text in which the
answer format, the design and the prohibitions all read alike — and a long block is where a writing pass
forgets what it was asked for. `render_sections` **drops an empty section** rather than emitting a
heading with nothing under it, because "a heading with nothing under it states a fact of its own that is
not true".

### 4.3 The prompt, section by section

**ROLE** — one sentence (`:986`):

> You are filling an already-scaffolded ESP-IDF project. The structure is LOCKED.

**TASK** (`:991`):

> Implement the goal INSIDE the existing skeleton: project `sen66-reader`, at `/…`, whose goal is `…`.
> The CONTEXT below is the reviewed design and the library's real API, and it is what the files are
> written from. FORMAT says what an answer looks like; RULES says what you may touch.

**FORMAT** (`:999`) — the JSON structure, once, with the example's path taken from the first writable root:

> Respond with a JSON object of the form `{"steps": [...]}`, where each step is one of
> (write_source_file / create_directory / declare_dependencies / build / test / parse_and_validate /
> tool_call). A step is `{"type": "<one of those>", ...its own fields}` — a `write_source_file` carries
> "path" and "content", a `create_directory` carries "path".
>
> The step's fields sit BESIDE "type", not wrapped in another object. The `<>` above marks where a
> file's source goes — it is the STRUCTURE of a step, never content: every file you write is real code for
> THIS design, and a body that is only a comment (`// the composition goes here`) is a failed answer.

**CONTEXT** — six blocks, concatenated, each one gated where it is built so an absent one is absent
rather than empty (`:1017`):

```
STRUCTURE CONTRACT:
{structure}

{framework_block}

{composition_block}

{composition_rules}

{component_apis}

{framework_hints}

{library_hints}
```

The **structure contract** is the only place the model is told what it may not touch (`:817`):

```
Structural files (DO NOT modify): CMakeLists.txt, sdkconfig.defaults, main/CMakeLists.txt,
  main/idf_component.yml, main/board.hpp, components/clock/CMakeLists.txt, …
Fill roots (you may write files + create subdirs here): main, components
Dependencies (declare each dependency ONCE via declare_dependencies, targeting this manifest):
Platforms: []
```

The **framework block** (`idf_projects.rs:5175`) is the recorded choice, restated so the model does not
choose again: *"FRAMEWORK: `actors` — already chosen and reviewed. Do not choose again and do not
mix."* It then gives the rules that make `actors` unmistakable — an edge carries **the receiver's**
message; spawn a receiver before its sender; a peer on a **cycle** is resolved by name in `init()`,
never in the constructor, and a registry is only ever the scheduler's — and it ends with the rule that a
driver is handed an open handle and `main/` opens the bus (§3.4):

> **do not open a second bus beside it**. Where the entry states no pins the `TODO` stands: open the bus
> there, add the part at `board::kSen66Address` (a medium mounts at its mount point instead) … The
> scaffold writes `sen66::BusHandle sen66_handle{};` **only when it could not open the bus** — a
> placeholder that lets the tree compile before anything is filled in, and **not** a line to leave.

The **composition block** is the design, item by item: every component with its role and bus, every
declared device with its wiring function and address, every unit as `id message`, `uses`, `sends to`,
and the wiring line. It exists because without it "the model writes a *different* application from the
one that was agreed, and nothing in the round trip says so".

The **composition rules** (`:960`) are the prohibitions, each one a thing a live run actually did:

> THE COMPOSITION IS THE ARCHITECTURE — implement it, do not approximate it:
> - Write every unit above with the **framework's own idiom** … — **not** a bare FreeRTOS `while (true)`
>   task, and **not** an `xTaskCreate` per unit.
> - The design's components belong to the **library** … Do **not** declare your own class in `main/` for
>   a component the design names: a second copy of the same driver is free to disagree with the first.
> - **Use only the methods the headers declare.** A component whose header offers only what a stub
>   offers — `probe()`, `run()` — has **no read API yet**: write the `TODO` where the call belongs, and
>   **do not invent** `read(...)`, `push(...)` or any other method. A call the library does not declare
>   is a file that does not compile, and the headers above are the whole API.
> - **A published component has no header to include and no handle to pass.**

The **headers** are the real API: `component_apis` writes out every header the design's components
ship, because "telling a model which components exist is not telling it what to call on them".

The **library hints** are the library's `SPIRE.md`, verbatim, under a heading that says what they are
(`:854`):

> LIBRARY HINTS — how the library this project builds on says it is meant to be used. Its author wrote
> this down, it is the architecture, and it is not in the code. Follow it.

**RULES** (`:1023`) — the guardrails, and the reason a plan comes back whole:

```
- You may write/modify files ONLY under the fill roots and create subdirectories beneath them.
- You may NOT write structural files.
- Dependencies may ONLY be added via declare_dependencies (server build/esp-idf, tool declare_dependencies,
  arguments: {"path": "<root>/…", "dependencies": [{"name": "...", "version": "..."}]}).
- Declare each dependency exactly ONCE, against the single dependency manifest above — do NOT add the
  same dependency to multiple manifests.
- Respond with ONLY the JSON object {"steps": [...]} — no other text.
- CONCISION: keep the plan SMALL (at most ~8 steps). If the goal needs files, limit each
  write_source_file to its ESSENTIAL content: write each use/import line EXACTLY ONCE and NEVER repeat
  any block of lines.
- NEVER loop: if part of a file's source repeats a previous block verbatim, stop and emit it only once —
  a truncated or looping response is a hard failure.
- Keep each content string under ~1200 characters.
```

**EXAMPLES** — deliberately absent. There is no corpus yet, and `render_sections` drops the empty
section, so the prompt promises no worked example rather than showing a heading with nothing under it.

### 4.4 How the prompt is kept inside the window

A model server's window bounds prompt **plus** answer, so the size of this prompt decides whether a
plan can come back whole. Three budgets bound it, all in characters, and all of them cut the **head**
(which is the architecture) and say in the prompt what was dropped:

| Section | Budget | Why that section |
|---|---|---|
| `LIBRARY HINTS` | 7,000 | it is prose, and its head is what the library *is* and how to use it |
| `COMPONENT APIS` | 20,000 | a backstop only: ~4 components at ~18,000 characters is untouched |
| `EXAMPLES` | 6,000 | empty today; the budget is here so the section cannot grow unbounded later |

The cut is never silent:

> … truncated at 7000 characters so this prompt fits the model's context window — the rest of this
> library hints (SPIRE.md) is on disk in the library.

The library this application builds on, `spire-esp32/idf`, has a 19.8 KB `SPIRE.md`, so **the hints are
truncated in the `sen66-reader` run** — which is exactly why the headers are the next section and are
left whole. And the length is logged where the prompt is complete, because "a truncating fill
(`finish_reason=length`) is unreadable without the number that caused it":

> Fill: prompt is {n} chars (~{n/4} tokens) — hints {h} chars, headers {h} chars

## 5. Stage four: running the plan

### 5.1 Reading the plan back

The parser is as forgiving as it can be about *structure* and strict about *content*
(`project_creation.rs:294`). Five key aliases are accepted for the step type — `step`, `action`,
`step_type`, `stepType`, `type` — because a live run wrote `{"type": "write_source_file", …}` for all
eight of its steps and **every one of them was discarded**: an entire plan rejected for its key's name.
Parameters are read from `arguments`, from `parameters`, or from the step object itself; a missing
description is filled in from the step's own parameters (`Add tokio@1, serde@1`).

The seven step types, and what each one actually does:

| Step | Effect |
|---|---|
| `write_source_file` | writes a file — **through the structural guard** (§5.2), then through the C++ normaliser (§5.3) |
| `write_build_config` | the same arm: this is the type that hits the guard hardest, since build files are locked |
| `create_directory` | a directory — only under a writable root, or above an existing structural file |
| `declare_dependencies` | adds each `{name, version}` to the one manifest the structure contract named |
| `build` / `test` | `BuildProject` on the root (debug, the target from the project's own config), and the test run |
| `parse_and_validate` | `ParseAndStoreSourceFile` over the paths it names, so the tree's symbols are in the build module's index — and what did not parse is reported |
| `tool_call` | an MCP or in-process module tool, checked against that module's `allowed_tools` whitelist |

Every step's result is **collected**, not thrown: the loop pushes a `StepExecutionResult` per step and
hands the list to the caller (`project_creation.rs:3127`). Nothing is rolled back step by step — the
tree's baseline is the git commit the skeleton made, a pristine "before" precisely so a writing
pass's changes can be read as a diff (`:1386`). That commit is **non-fatal**: a machine without git, or a
directory git will not take, logs `git scaffold baseline skipped` (`:2968`) and generates anyway. The write
path may not depend on a review convenience.

### 5.2 The structural guard

Two rules, enforced inside `execute_step` before any write happens
(`project_creation.rs:2322`, `:2332`), with the reason in the message:

> Structural guard: 'CMakeLists.txt' is a locked structural file (build config / structure). Declare
> dependencies via declare_dependencies instead.

> Structural guard: '…' is not under a fill root ["main", "components"] — you may only modify files
> inside the scaffolded source tree.

and for a directory:

> Structural guard: cannot create directory '…' — only under fill roots ["main", "components"]

`main/main.cpp` is writable because the skeleton says so (§3.3); everything else the model can reach is
inside a unit's own component, which is exactly the surface it should have.

### 5.3 The three repairs applied to every C++ write

A writing pass is a model writing code, and in a C++ unit it reliably reverts the few things the skeleton got
right. Three of those have exactly one correct answer, so they are fixed **in code, on the way to disk** by
`normalize_filled_cxx` (`idf_projects.rs:1992`), rather than shipped and caught by a build:

| Defect | What the model writes | What is written instead | Why it is unambiguous |
|---|---|---|---|
| the framework's include path | `#include <spire/actor.hpp>` | `#include <actor.hpp>` | `spire` is a namespace, not a directory — the `<spire/…>` form names a file that does not exist |
| the `_unit` namespace | `namespace clock {` | `namespace clock_unit {` | a unit id that collides with a system header (`::clock` in `<time.h>`) gets `_unit`; a chip build refuses it otherwise |
| its closing brace | namespace opened, `}` forgotten | `}  // namespace clock_unit` | a file that ends inside a namespace does not compile |

It changes nothing for an ordinary unit (`sensor` stays `sensor`) and nothing for a file that is already
correct — which is what lets it run over every writing pass without exception. All three were the model's
mistakes in the live SEN66 build, in that order.

## 6. Stage five: verify, finalise, build, repair

### 6.1 A check that reads the tree instead of the code

The writing pass is over and the tree compiles? Then the interesting question begins, because a **flat
FreeRTOS poll loop compiles**. A live run was handed the reviewed `actors` decomposition, the framework's own
idiom and the library's headers, and answered with one flat loop and its own `Sps30`/`Sht20` classes —
and nothing caught it. So `createProject/VerifyApplication` checks the five things that *are* checkable
without reading the code as a person would (`handle_verify_application`, `coordinator.rs:9605`) — from four
pure checks:

| Check | Catches |
|---|---|
| `composition_gaps` | the framework's own markers absent from `main/` and `components/` (one flat loop, no spawns), or a component the **library** owns re-declared in the tree |
| `unopened_bus_seams` | a `…::BusHandle x{};` nobody opened — **builds, starts, reads nothing** |
| `invented_bus_seams` | a `…::BusHandle` for a `published` component: a type nothing declares |
| `spawn_argument_gaps` | a `scheduler.spawn<…>` whose arguments no longer match the constructor its header declares — added, dropped, reordered or retyped |

The second is the one worth dwelling on, because it has **no other symptom**. The application compiles,
spawns every unit, starts, and every read returns nothing. The sentence it emits names the file, the line,
the cost, and the fix:

> main/main.cpp:63 still declares `sen66_handle` as a value-initialised bus handle — the scaffold's
> placeholder, not a handle any bus returned. The unit spawned with it gets a null device: it builds, it
> starts, and every read from that part returns nothing. Open the bus at the `TODO` beside it (if it is
> not open yet), add the part at the address `main/board.hpp` states, and hand `spawn` the handle that
> open-and-add call returned.

The **invented** handle is reported apart from the unopened one **because the fix is different** — an
unopened placeholder is a bus to open; an invented one is a line to delete and a component to reach
through its own upstream API. A tree can have both, and the live `sen66-reader` did: the sensor's handle
was genuinely left open, the radio's was a type nothing declares.

None of the three is a compiler, and none claims the composition is **right** — only that it is not
obviously *absent*. An actor that exists with wrong wiring is the build's to catch and the reader's to
judge; a whole architecture that never arrived is neither, and that is the failure these three exist for.

The answer is one object with **two questions in it**, deliberately kept apart:

```json
{ "ok": false, "gaps": ["…"], "freshness": { "state": "stale", … } }
```

`ok` is about the tree and asks the caller to do something. `freshness` asks whether the *decision*
recorded behind that design still describes it — a fact about the project's history, answered against
`composition.spire` as it is now, and **nothing in it can fail the pass**: an unreachable graph or a
broken record is `unknown`, with the reason. Editing the composition is the supported way to change a
design, so a stale design is not a broken tree, and a caller that confused the two could act on neither.

This pass writes nothing and repairs nothing **of its own**: what to do about a gap is the caller's, and a
second writing pass is not obviously the answer. But the caller holding this answer is often the one that
*cannot* act on it — a sheet has no editor to hand a person, and the gap is one edit away from cleared — so
the door can run the repair itself, and only when it is asked:

```json
{ "rootDir": "…/sen66-ble", "application": { … }, "projectName": "sen66-ble", "refill": true }
```

`refill: true` runs the **same rounds** §6.5 describes — the scaffold's `fill_roots` are the permission and
its own entry point (`main/main.cpp`, which the lock keeps from a fill) is the one structural file a repair
may rewrite, the write goes through the fill's own normalizer and an answer to the entry point must keep
every `spawn` and opener the scaffold wrote, a round is kept only when the gaps strictly fall, and one that
does not is put back byte for byte — and answers with `refill: { rounds, gapsBefore, gapsAfter, rewritten,
reverted, refused, unrepaired }` beside the same `ok`, `gaps` and `freshness` it always carried. The `gaps`
in the answer are the tree's **after** the rounds, so `ok` stays the tree's verdict rather than the repair's.

**Off by default here, on by default at the build door**, and the asymmetry is the decision: a build's promise
is a built application, so repairing is what it is *for*; a check that writes without being asked is one whose
answer a caller can no longer compare against the tree it just named. `refill` is absent from an answer whose
rounds never ran — a tree with no gaps, or one with no stored scaffold to say what a model may rewrite.

The wizard uses this: `SpireBridge.verifyComposition` sends `refill: true` and `maxRounds: 2`, and names each
file the core rewrote in the run's log (`Repaired main/main.cpp: 1 file repaired: 2 gaps → 1`). Two rounds,
because the sheet makes this call once: the gap a round leaves is the one only the next check can see, and a
caller with no second attempt would stop one edit short. A run that still stops on gaps says the repair was
tried, so the message never tells a person to fix something nothing attempted.

### 6.2 The manifest, corrected against what the writing pass actually wrote

The skeleton states the design's dependencies before the composition exists — the board's BSP
unconditionally, because a design that named a board intends to use it. The writing pass is what decides
whether it *did*. In a live run the composition stubbed the display and the touch panel, so the BSP and
everything it carries was downloaded, compiled, and then thrown away because nothing used it: the first
build's **minutes** rather than its seconds.

So `finalize_application_manifest` (`idf_projects.rs:4636`) decides once, after the tree is written and
before the build:

- read the sources under `main/` — a `#include` of a board header, or any `bsp_` use (`board_support_referenced`);
- keep every component the design marked `published` (stated, not inferred);
- keep the board's BSP only when the composition reaches for board support;
- and if that leaves nothing, **delete the manifest** rather than ship a file promising a dependency
  nobody declared.

The `#include` test is line-based on purpose: a comment saying "the display is not wired up yet" is not a
use of the display, and a substring search would pull eighteen components back for it.

### 6.3 The build

A real `idf.py build` through the build module — `BuildProject` on the project root, `debug`, the target
from the project's own config (`project_creation.rs:2721`) — and the compiler's output is kept
**verbatim**: from here on, every message a repair repeats is the compiler's, not a summary of it.

That verbatim output is the whole hand-off between §6.3 and §6.4. A build that fails produces nothing
subtler than text, and the next stage's only strict requirement is that the text be unedited.

### 6.4 The repair loop

`createProject/Repair` (`handle_create_project_repair_from_build`, `coordinator.rs:10259`) is a rewrite pass
over whichever files the compiler named, and it demands three things because each is a permission or a
truth:

| Required | Why |
|---|---|
| `rootDir` | the project the build ran in, and the tree its paths are read against |
| `diagnostics` | **the build's own output, verbatim**, so the messages a repair repeats are the compiler's and not a summary of them |
| `spec` | `fill_roots` is the whole permission this repair has |

Then, per round:

1. `group_diagnostics(&diagnostics)` — the output grouped by file. **No `error:` line means no repair**
   (`a warning is not a broken build`), and that answer is built by the same `repair_reply` as a real one
   so the two structures cannot drift. They *had* drifted: the nothing-to-repair answer omitted two lists, and
   a warning-only build came back as `the repair could not run: Key 'refused' not found`, taking the whole
   build → repair → rebuild verify down with it.
2. `repairable_sources(root, &spec.fill_roots, &found)` — a file outside the writable roots is not
   repairable, by the same rule the writing pass obeys. Every other error has one home, the first writable
   candidate, so a repair does not spread into a file the compiler only named in passing; an
   **overload-resolution** failure is the exception, because it names a call site *and* the declaration it
   could not match and either could carry the fix, so both are repaired.
3. Per file: read its current content, collect **every line of every diagnostic** that named it — the
   `note:` lines included, since the note saying what the compiler *expected* is usually the whole repair —
   and gather `related_sources`, the other writable files the diagnostic named, as read-only context so a
   mismatch spread across two files is lined up in one pass instead of looping on one of them.
4. `compile_fix_prompt(path, content, lines, related)` → one model call → `llm_rewrite`, whose
   **tree-sitter gate** is what makes it safe to hand the result to a writer: a rewrite that no longer
   parses is dropped, not written.
5. A rewrite that passes the syntax check becomes an ordinary `WriteSourceFile` step:
   `Repair main/sen66_sensor.cpp (7 compiler lines)`. Because it is *the same step type*, it goes back
   through **the same executor** — the structural guard, the C++ normaliser, the same writer.

The answer is `{ steps, diagnostics, refused, unrepaired, next }`: what it wants to write, how many
diagnostics it acted on, what it refused and why (`cannot read it: …`), what stayed unrepaired, and what
the caller should do next. The caller then re-runs the build and decides whether another round is worth it
— the loop is **bounded by the caller**, not by this pass, which is why the reply carries `next` rather
than a promise.

### 6.5 One call for the whole tail

Sections 6.1–6.4 are four legs in a row, and every caller that wanted a *built* application had to hold
them in the right order itself — the SwiftUI sheet did, and a person at a terminal could not. So the four
are also one door, `createProject/BuildComposition` (`handle_build_composition`, `coordinator.rs:10114`):

```json
{ "rootDir": "…/sen66-ble", "force": false, "settle": true, "repair": true, "maxRounds": 2 }
```

It answers with `ok`, the `phase` that answered — **`composition` | `manifest` | `build` | `host-tests` |
`built`**, which says *which leg refused* — and `gaps`, `platform`, `manifest`, `build`, `hostTests` as each
leg produced them. `maxRounds` is the one cap shared by both loops that have one: the gap refill's (default
1, clamped to 3) and the compile-and-fix loop's (default 5, clamped to 10), so a caller that sets it sets
both.

The order is the point, and two of the choices in it are refusals:

- **verify first, and refuse on a gap** — a tree that does not match its design is built anyway by anyone
  who starts with `idf.py`, so the first thing this door does is the thing that says no. `force: true` is
  the only way past it, and it is the caller *saying* they know;
- **settle the manifest second**, because `finalize_application_manifest` decides from the sources as they
  are — after a repair, not before;
- **build third, repair fourth, and re-verify between rounds** — the repair loop is bounded by `maxRounds`
  here rather than by a caller's judgement, and a round that does not move the compiler's error count ends
  the loop instead of spending the next one on the same text.

`repair: false` stops at the first build's verbatim output, which is what a caller who wants to read it
themselves asks for — the same `build_build` leg, no pass over it.

**A gap that names a file is repaired before the refusal is final.** The `ScaffoldSpec` the tree was
written from was kept beside its design when it was scaffolded (`composition_persist`), so this leg reads
back what the scaffold left open and asks a model for a whole-file rewrite of each file a gap names —
`main/main.cpp:12 still declares … as a value-initialised bus handle` is one edit away from cleared, and a
refusal that only a person with an editor can act on is a dead end for everything else. The scaffold's
`fill_roots` / `structural_files` are the permission — plus its own entry point, `main/main.cpp`, which the
lock keeps from a fill and hands to a repair (`generic_helpers::transcribed_source`) — the answer goes
through the fill's own normalizer (`idf_projects::prepare_filled_source`) and must keep every
`scheduler.spawn<…>` and `board::open_<id>()` that made the entry point structural
(`idf_projects::wiring_removed`), and a round that does not strictly reduce the gap count is put
back byte for byte. The answer — or the refusal — carries `refill: { rounds, gapsBefore, gapsAfter,
rewritten, reverted, refused, unrepaired }`. `refill: false` asks for the refusal as it stands, and a gap
that names **no** file (`the composition uses no spire::Actor`) is never attempted: settling that is a
fill's work, and the report says so instead of spending a model turn on one file of a whole tree.

The rounds are one shared helper (`settle_composition_gaps`, `coordinator.rs:10025`), and that is more than
tidiness: this door and §6.1's check judge a round by the **same** call — `verify_application_against`, the
check the caller was refused by — so a repair cannot be measured by a second opinion that could disagree with
the refusal that asked for it. What each door owns is only its answer: this one wraps the rounds in a gate
that either opens the build or refuses, and the check wraps them in the verdict it already had.

### 6.6 A command that needs no client

`spire-esp32 --build-composition <dir>` is the same door from a shell: it starts the same actors (the
coordinator, the ToolRouter, the BuildManager, the LLM leg), makes the one request, prints the answer as
pretty JSON and exits `0` or `1` on `ok`. It is deliberately one-shot — it announces no port and waits for
no client, and the process ends when the answer arrives — so the pipeline can be run in CI, or against a
checkout, by someone who is not in the app. That is more than tidiness: `accept()` waits for a connection,
so a run that took the ordinary startup path would sit silent and forever at a socket nobody is going to
open.

```
spire-esp32 --build-composition ../sen66-ble                  # verify, settle, build, repair with the defaults
spire-esp32 --build-composition ../sen66-ble --force          # build even though the tree has gaps
spire-esp32 --build-composition ../sen66-ble --no-repair      # stop at the first build's output
spire-esp32 --build-composition ../sen66-ble --no-settle      # leave the manifest exactly as written
spire-esp32 --build-composition ../sen66-ble --no-refill      # a gap is refused, not handed to a model
spire-esp32 --build-composition ../sen66-ble --rounds 4       # more rounds for both loops before giving up
```

`ok: false` exits `1` and the answer is still printed, because the gaps are the useful part of a failure.

### 6.7 What "done" means

A run is finished when all three are true, and each one is a separate answer from a separate check:

- `ok` from `VerifyApplication` — the tree's structure holds: actors spawned with the arguments their
  headers declare, no re-declared component, no open placeholder, no invented type;
- a clean `idf.py build` — the compiler's silence, not the model's confidence;
- the manifest lists exactly the dependencies the sources reach for.

Nothing in the pipeline **claims** a working application on the strength of a build alone. That is the
whole structure of the story: every leg states the fact it established, and the ones that cannot know say so.

## 7. Before and after, on the same design

Everything above describes the pipeline **as it stands**. The `sen66-reader` checkout on disk is older than
part of it, which makes it a useful pair: the same `composition.spire` in, two different trees out.

### 7.1 The tree as it was written ("before")

`main/main.cpp:59` sent the person to the wiring by hand:

```cpp
    // TODO: replace each bus-handle placeholder with the handle the opened bus returned, and
    // mount each storage medium at its mount point. Until then a driver built from one is a null
    // device: the tree compiles, and nothing runs yet. What is left here is the pins, the buses,
    // the addresses and the mount points — facts about this board, not about the composition.
    sen66::BusHandle sen66_handle{};  // `sen66` — TODO: the handle its bus returned
```

and `main/board.hpp:26` carried the instruction instead of the code:

```cpp
// TODO: open each bus above and add every device at its address — the handle that comes
// back is what `main/main.cpp` gives the driver, and a storage medium mounts at the mount
// point above. Until a bus is opened, a zero-initialised handle stands in for it.
```

The addresses and the mount point were right — `kSen66Address = 0x6B`, `kSdCardMountPoint = "/sdcard"` —
and the spawns were a faithful transcription of the reviewed design. The two facts a *board* catalogue
entry also holds, the pins and the bus, were left for a person (or a writing pass) to look up. That tree
builds, starts, spawns four units, and reads nothing.

### 7.2 The same design, emitted now ("after")

The board entry states `i2c: { sda: GPIO7, scl: GPIO8 }`
(`~/.spire/spire-esp32/boards/waveshare-esp32-p4-wifi6.yaml:57`), and a pair that is SDA and SCL over GPIO
numbers is exactly what `board_open_block` accepts (`idf_projects.rs:1088`). So the skeleton fills in that
placeholder itself — the full emitted header is in §3.4 — and the difference is three lines of it:

| | before (§7.1) | after (§3.4) |
|---|---|---|
| `board.hpp` | a `TODO`, no code | `detail::i2c_bus()` + `board::open_sen66()`, from the catalogue's pins |
| `main.cpp` | `sen66::BusHandle sen66_handle{};  // TODO: the handle its bus returned` | `const sen66::BusHandle sen66_handle = board::open_sen66();` |
| `main.cpp`'s comment block | "replace each bus-handle placeholder …" | "…opens that bus and adds the part at its address. Each handle below is what those opens returned" |

The `TODO` is gone from both files, and the tree that builds, starts, spawns four units and reads nothing
becomes a tree that builds, starts, spawns four units and **reads a SEN66**. Nothing else in either file
moved: the addresses, the mount point, the spawn order and every argument list are byte-identical, which is
the point of the split — the emitter gained a fact (the pins) without re-deciding any it already had.

Two consequences worth stating plainly:

- In a fresh run `unopened_bus_seams` has **nothing to report**. It is not dead code: it is the guard for a
  board whose catalogue entry states no pins, which leaves the placeholder exactly as §7.1 wrote it, and for a
  writing pass that deletes an open and puts a placeholder back.
- The `sen66-reader` tree on disk cannot be "fixed" by re-running the emitter over it, and should not be:
  it is a skeleton plus a writing pass, and the emitter is not a patcher. A tree that should have the opens is one
  generated from scratch, which is what the register-a-project flow does.

## 8. The pipeline at a glance

| Stage | In | Out | The fact it establishes | Refused by |
|---|---|---|---|---|
| composition | `composition.spire` | `ApplicationSpec` | which units exist, how they are wired, which board | the parser; `board_compat::check_spec` |
| skeleton | spec + board YAML | tree of files | every structural fact: build files, `board.hpp`, `main.cpp`'s structure | — it is the thing that writes |
| writing pass | prompt + writable roots | unit sources, `main.cpp`'s wiring | what each unit *is*, and the board facts it must reach for | the structural guard; `normalize_filled_cxx` |
| verify | the written tree | `{ok, gaps, freshness}` | the structure holds — no flat loop, no open placeholder, no invented type | `ok: false` with a gap written out as a sentence |
| finalise | the written tree | a corrected manifest | the dependencies are the ones the sources reach for | — |
| build | the tree | compiler output, verbatim | it compiles | the compiler |
| repair | compiler output + `fill_roots` | rewrite steps, or "nothing to repair" | the diagnostics are answered, one file at a time | the tree-sitter gate; the same structural guard |

Read down the last two columns and the structure of the whole thing is visible: **each stage can only refuse
the fact it owns**. The skeleton cannot be told a component has the wrong pins; the writing pass cannot
edit a `CMakeLists.txt`; verify cannot fix anything, only say what is wrong; the repairer cannot write a
file the writing pass could not have written. That is what makes the pipeline safe to run unattended, and
it is also why the answer to "why did my app compile and read nothing?" is a *sentence with a file and a
line*, not a stack trace: the stage that could have known is the stage that told you.
