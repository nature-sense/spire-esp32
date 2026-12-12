# spire-idf

<!--
  What this library provides, and **how it is intended to be used**.

  This file is the contract between whoever wrote this library and the model that will build against
  it — a component added here, or an application built on it. It is where an *architecture* lives, and
  the tool knows nothing about actors, tasks, mailboxes or protocols. Keep it true as components
  arrive; an invented rule is worse than a missing one.
-->

## Provides

**The framework** — three components, already here, and not mandatory:

- **`ramen`** — the **dataflow** framework (upstream `Zubax/ramen`, MIT, C++20): typed ports
  (`ramen::Pusher` / `Pushable` / `Puller` / `Pullable`), `>>` to wire them, and topics. Pushing is
  **synchronous and inline**: a producer's `Task` runs every wired behaviour before its `Pusher`
  returns. There is no scheduler, no mailbox and no runtime — one task runs a whole chain.
- **`actors`** — the **classical actor** framework: a **scheduler** that owns the actors and stops them
  in reverse, a **registry** for reaching a peer you cannot be handed a ref to, typed **refs** to send
  to, and `on_message`. An actor is a mailbox (a FreeRTOS queue), a task of its own, and a message
  type; a sender holds an `ActorRef<Message>`, never the actor, so a slow actor cannot stall a fast one
  and the order between two actors is a queue's order:

  ```cpp
  struct Add { int amount = 0; };

  class Counter final : public spire::Actor<Add> {
  public:
      explicit Counter(std::atomic<int>& total) : total_(total) {}
  protected:
      void on_message(const Add& message) override { total_ += message.amount; }
  private:
      std::atomic<int>& total_;
  };

  spire::Scheduler scheduler;                                    // owns them, stops them in reverse
  auto counter = scheduler.spawn<Add, Counter>("counter", 4096, 5, tskNO_AFFINITY, total);
  scheduler.start();                                             // nothing runs before this
  counter.send(Add{3});
  scheduler.stop();
  ```

  Spawn everything and wire it **before** `start()` — a message posted early waits in its mailbox,
  which is what makes wiring order irrelevant. An actor that refuses in `init()` starts nothing, and
  a full mailbox refuses the sender rather than blocking it.

  **Spawn a receiver before its sender, and hand the ref over.** For `a -> b` the receiver `b` is
  spawned first, then its ref is passed to `a` at `a`'s `spawn` — so a peer is a **constructor
  argument** (`spire::ActorRef<Peer::Message>`), which is also the order they must start in. An actor
  is constructed with the peers it reaches, and never fetches one by name:

  ```cpp
  auto b = scheduler.spawn<BMsg, B>("b", 4096, 5, tskNO_AFFINITY);
  auto a = scheduler.spawn<AMsg, A>("a", 4096, 5, tskNO_AFFINITY, b);   // b's ref, handed over
  ```

  Only a peer that **cannot** be handed a ref — because it must reach you in turn, a **cycle** — is
  reached **by name**: the actor takes a `const spire::Registry&` **in its constructor**, keeps it as
  a member, and resolves the peer in `init()`, where every actor exists. `main/` hands it over at
  `spawn` by dereferencing the scheduler's registry:

  ```cpp
  class Forwarder final : public spire::Actor<Add> {
  public:
      explicit Forwarder(const spire::Registry& registry) : registry_(registry) {}   // injected
      bool init() override {
          counter_ = registry_.get<Add>("counter");   // `.`, not `->` — registry_ is a reference
          return counter_.valid();                     // false refuses to start
      }
  protected:
      void on_message(const Add& message) override { counter_.send(message); }
  private:
      const spire::Registry& registry_;
      spire::ActorRef<Add> counter_;
  };

  // main/ hands over the scheduler's registry — a shared_ptr, so dereference it at spawn:
  auto forwarder = scheduler.spawn<Add, Forwarder>("forwarder", 4096, 5, tskNO_AFFINITY,
                                                   *scheduler.registry());
  ```

  A `Registry` is the scheduler's and only the scheduler's. There is no `spire::Registry::instance()`
  and no static `spire::Registry::get`, and `spire::Registry()` does not even compile — so an actor
  never makes one and never keeps one as a global; it is *handed* the scheduler's by reference. Resolve
  by name **only** in `init()`, never in the constructor: the registry is complete only after every
  `spawn`.

  **`spire::ActorRef<M>` has four members and nothing else** — `valid()`, `send(const M&, TickType_t
  wait = 0)`, `waiting()`, and `==`. It is a **value, never a pointer** (`ref.send(Reading{})`, never
  `ref->send(...)`, and there is no `.get()`), and it is created **only** by `scheduler.spawn` or
  `registry_.get<M>("name")` — a default-constructed ref is an *invalid* one, not one to set later, and
  `new ActorRef<M>` does not exist. A ref also says nothing about what the receiver **did** with a
  message: no `seen()`, no `count()`, no `size()`, no `received()`. A case that wants to know that
  spawns a **recording double** (a `spire::Actor<M>` with a public counter it increments in
  `on_message`) and reads the double's own member. And it **waits** for the change, because the actor
  runs on its own task — `test/actors_test.cpp`'s `wait_for(...)` is that idiom, and asserting the
  instant `send` returns asserts a race.

- **`toolkit`** — `spire::Task`: one loop, on a task of its own, with a stated stack, priority and
  core. `start(const char* name, std::uint32_t stack_bytes, UBaseType_t priority, BaseType_t core,
  void (*body)(void*), void* arg)` takes a **free function** and its `void*` — never a lambda — returns
  false when FreeRTOS refused, and the loop it starts is `while (task.should_run())`, with `stop()`
  waiting for it. It is the **only** thing the two frameworks share: neither requires the other, and a
  component requires neither. It also carries `SPIRE_LOGx` (`include/logging.hpp`) — the one logging
  seam, which is `ESP_LOGx` on a chip and the same line on a host, so a unit's logs compile in its host
  test too. See [Logging](#logging).

**Components** — the payload. Add lines here as they arrive:

- **`sht20`**, **`sps30`** — I²C **sensor** drivers (temperature and humidity; particulate matter). One
  device, one bus, and a host test each that runs the protocol against a fake bus.
- **`sen66`** — an I²C **environmental** sensor driver (PM1.0–PM10, temperature, humidity, a VOC index, a
  NOx index and CO₂). It is the SPS30's stateful structure with a richer frame: start, watch for a sample,
  take it — and one `read` returns all nine values, because the device sends them together and half a
  sample is not a sample. Its seam keeps the waits the part's own driver states (50 ms after start,
  1400 ms after the fan stops, 20 ms between a command and its reply), so a fake can check that they
  happened rather than trusting that they did. It also carries the part's **long-term accuracy**:
  `activate_sht_heater()` with `read_heater_measurement()` (the decontamination cycle, idle only, then
  20 s before the temperature is the room's again), `start_fan_cleaning()` (ten seconds at full speed,
  then 10 s), and `read_voc_state()` / `write_voc_state()` — the eight opaque bytes that let a boot
  skip the week the VOC algorithm spends learning a room. Those waits are the **caller's**, deliberately:
  they are waits in a product's cycle, not gaps in an exchange, so the driver does not spend them and a
  unit that owns the cycle does.
- **`bm8563`** — an I²C **real-time clock** driver (a battery-backed wall clock: the PCF8563-compatible
  part). It reads the calendar and — unlike the sensors — also **writes** it, so its seam carries the
  write form and its fake can refuse one. `now()` reads **false** when the part's voltage-low flag is
  set, which is the part saying its count is wrong: a time that cannot be trusted is not a time, and it
  is the caller's cue to set the clock from a source it does trust.
- **`axp2101`** — an I²C **power-management IC** driver (a battery board's PMIC): the part's identity,
  whether a battery is connected, whether it is charging, the battery voltage in millivolts, and the
  part's own gauge. It **reads and does not configure** — the power tree a board brings up is that
  board's, and a driver that rearranged it would be one no board could adopt.
- **`bmi270`** — an I²C **inertial measurement unit** driver (a six-axis accelerometer and gyroscope,
  and the part's own die temperature): presence by its chip ID, and one `read` of all six axes in the
  units the datasheet's conversions give. It **reads and does not configure**, like the PMIC beside it —
  and it goes one step past assuming, because the full scale is a *setting*: `read` asks the part for its
  ranges rather than trusting the reset default, so a board that chose ±16 g reads in g instead of in a
  number wrong by eight. Bringing the part up — its power mode, its ranges, and Bosch's configuration
  file — is the board's, so a part that was never brought up answers `probe` and reads *still*: a
  reading that is real and unmoving, which is the caller's to tell from a device that is still.
- **`rolling_average`** — a scalar-averaging **algorithm**. No device, no bus, no board.
- **`st7789`** — an SPI **display controller** driver (a colour LCD panel): the power-on sequence, the
  addressing window, and `flush()`. The panel's facts — size, colour order, init commands — live here;
  the board's — the reset line, the data/command line, the clock — do not.
- **`ili9342`** — the SPI **display controller** the CoreS3 carries, and the same structure as `st7789`:
  the panel's facts — size, the frame it is left in, the init tables, `flush()` — live here, the
  board's do not. Two things are its own. It is told which **revision** it drives — the same glass
  ships with an ILI9342C or an ILI9342E, and the two want different power-on tables, so guessing is not
  an option — and its panel needs **timing** as well as bytes: an interval after sleep-out and another
  after display-on. That is why its seam is three calls where `st7789`'s is two: `bus_delay_ms` is the
  panel's fact too, and the fake records it so a case can prove the wait happened.
- **`ft6336`** — an I²C **touch controller** driver (a capacitive panel): presence, and the point being
  touched. Read with `bus_write_read`, like any register.
- **`lvgl_display`** — the LVGL **surface** for a panel driver: one `lv_display`, the draw buffer LVGL
  renders into, the `flush_cb` that hands each changed rectangle to a **pixel sink**, and the tick. It
  owns no task — `render()` is one `lv_timer_handler()` pass — and names no device: `sink_of(panel)`
  builds the sink from any driver whose `flush()` has the panel's signature (`st7789`'s), so *which*
  panel LVGL draws on stays the application's decision, where the board facts are. It is the one
  component here with **no host test**: LVGL is vendored for the chip and compiled by this project's
  build, so `idf.py build` is the test — it compiles the bridge, and the **link** is proven where the
  bridge is used, an application that makes a `Display`.
- **`ble`** — a **GATT peripheral**: services and characteristics over the nimBLE host, with a
  characteristic's value as the bytes of one FlatBuffers message. It is the one component here whose
  radio is *not* on the chip it runs on — this board's is an **ESP32-C6** behind `esp_hosted` over
  SDIO — so the stack sits behind a **seam** (`Host`, like a driver's bus) and the model is
  host-tested against a fake that records every registration and plays a peer's write. nimBLE needs
  the whole GATT table **up front**, and that is the structure a caller sees: `add_characteristic`
  *records* and `start()` is the one call that registers anything. FlatBuffers comes through
  `idf_component.yml` — the first **managed dependency** here — and only `ble_flatbuffers.hpp`
  includes it, so the model stays testable without it. Bringing the radio up — the C6, the SDIO
  link, `CONFIG_BT_NIMBLE_ENABLED` — is the application's, where the board facts are.

## Choosing a framework

- **Human timescale, interactive, command/event-driven → `actors`.** A touch screen, a menu, a reading
  that updates once a second, a device reacting to commands and timers while holding state of its own.
  A unit that has to *wait* for its inputs is a mailbox, a task and `on_message`: post a message and get
  on with something else, and a slow unit is slow without stalling a fast one.
- **Machine timescale, high-rate data flowing through stages → `ramen`.** Frames, kHz samples, an
  inference pipeline: a value is *moved and transformed* rather than *waited on*. Inline dispatch is
  simpler and faster than a queue, and one task runs the whole chain — so give the producer's task a
  stack that holds its consumers.

The distinction is not "streaming versus agents" — a stream is a **component's** job either way (a
sensor bus and a status channel are both drivers). It is whether the application **reacts** to the data
or **pumps** it through stages.

Neither is required. A library of plain components that uses neither is a valid library — and a
component must never assume which framework it is used under.

The choice is made **per application**, before the decomposition: the decomposition *is* the framework,
so the two are decided together rather than one being fitted to the other. An application records the
choice in its `CMakeLists.txt` — `set(SPIRE_APPLICATION_FRAMEWORK actors)`, or `ramen` — so no later
reader has to deduce it from the structure of `main/`.

## How to use it

**A component holds a device or an algorithm, and nothing else.** It takes a bus handle, or its
inputs, and it knows no pins, no addresses, no `Task` and no framework — that is what makes it
reusable and what makes it testable on a host.

**A driver takes a bus handle, so the application opens the bus.** A driver's constructor is handed its
own `<ns>::BusHandle` and knows **no address**; the bus, the pins and each part's address are the
*application's*, written in `main/board.hpp` (`board::kSen66Address`). A unit that wraps a driver
therefore takes that handle as a **constructor argument** and holds the driver in a
`std::optional<<ns>::<Part>>` set with `emplace(handle)` — a driver is non-copyable, so never a plain
member and never an assignment. **`main/` opens the bus**, and the scaffold writes that open whenever the
board's catalogue entry gives the bus's pins — `board::open_<part>()`: the bus on those pins, the part
added at `board::k<Part>Address`, called from `app_main`. A bus the entry says nothing about is left as a
value-initialised handle beside a `TODO`, which is the half a fill still owes; replacing that placeholder
with the handle the opened bus returned (a storage medium mounted at its mount point instead) is what
makes the unit hear the device. A tree that keeps the placeholder builds, spawns, and drives nothing:
every read from that part returns nothing, and no compiler says a word about it.

**A peripheral takes a host, the way a driver takes a bus — and the radio stays the application's.**
`ble::Peripheral` is handed its own `ble::Host` and knows no device name, no service and no
characteristic; those are the *application's*, written in its composition (`network.ble`: one service
with a `uuid` and a `name`, and characteristics carrying a `uuid`, a `direction` and the `messages` they
carry). The host is the binding, and `main/` constructs the one for its board (a `ble::NimbleHost`)
**before** the scheduler, so it outlives every actor holding a reference to it, and passes it into
`spawn`; bringing the radio up — the companion chip, the hosted HCI transport,
`CONFIG_BT_NIMBLE_ENABLED` — is `main/`'s, where the board facts are. An actor that owns the link
takes that `Host&` as a **constructor argument** and holds the peripheral in a
`std::optional<ble::Peripheral>` set with `emplace(host)` — the driver-wrapping structure, one seam over.
`init()` builds the **whole GATT table** from the composition and nothing else: a
`ble::Characteristic{uuid, property}` per characteristic, `Property::Notify` for `direction: notify`
and `Property::Write` for `direction: write`, its `set_on_write` called **before**
`add_characteristic` (which keeps a copy), then `add_characteristic(service_uuid, …)` for each,
`on_link_change(...)`, and one `start(device_name)` — `add_characteristic` only *records*, and
`start()` is where the stack comes up and the first service is advertised. `shutdown()` calls
`stop()`. A write and a link event arrive on the host's own task, so a callback only **posts**
(`self().send(...)`); the command is built in `on_message`. The link *is* a command — connected is
the composition's start, disconnected its stop — a `notify` message is `publish(uuid, value)` when it
arrives, and a write characteristic's message is posted as the command it names. **A UUID is written
in RFC 4122 string order and `ble::Uuid::from128` wants it as it goes on the air, little-endian**:
reverse the string's bytes, last pair first, or the UUID registered is not the one `publish` and the
write route look up. A value is opaque bytes (`ble::Value`); the typed half is `ble_flatbuffers.hpp`,
and a message with no on-air form yet is a buildable `TODO`, not a guessed layout.

**An application holds the composition**: the board facts (pins, bus, addresses), the wiring, and the
**actors**. **An actor is a component of its own** — `components/<actor>/`: a message type, the state
behind it, a mailbox and a task — and the **message types** are a component beside it, because a sender
holds `ActorRef<Receiver::Message>`, so the type on an edge belongs to the receiver and two actors can
share one message. `main/` is then what is left: the spawns, the wiring and the board facts. A **ramen
stage** is not a component of its own — the chain is one task and its stages are inline — so the stages
live with the wiring. A component, either way, carries no mailbox and no task: an actor wraps it.

**A display is wiring, and the panel is the application's.** LVGL draws into memory, not at a panel:
`lvgl_display::Display` owns the `lv_display`, the draw buffer and the flush callback, and reaches the
panel through a **sink** — `lvgl_display::sink_of(panel)`, built in the application from the driver it
constructed. That is the whole of the composition, and it is why `lvgl_display` never names `st7789`:

```cpp
st7789::St7789 panel{bus_device};      // the application's SPI device: its pins, its DC line, its clock
panel.init();                          // the panel first — the first flush goes into it
lvgl_display::Display display{lvgl_display::sink_of(panel), st7789::St7789::kWidth,
                              st7789::St7789::kHeight};
display.init();                        // lv_init, the tick, the buffer, the flush_cb
```

Nothing else is LVGL's to hold: `render()` is pumped by whichever loop the application gives a screen
(an actor of its own, usually), `handle()` is there for what that loop needs from the `lv_display` — the
active screen, a theme, or the `lv_indev` built over `ft6336` — and a touch panel is that same structure one
level down.

**This library's build compiles the bridge; an application's build links it.** Nothing in `main/` here
makes a `Display`, so `idf.py build` type-checks and compiles the component but never pulls it — or LVGL
behind it — out of its archive. An application that makes one is what proves the link, and the proof is
two symbols or none:

```sh
# in an application that makes a Display; both arrive together, or the link failed
xtensa-esp32s3-elf-nm -C build/*.elf | grep -E ' T (lv_init|lvgl_display::Display)'
```

**The lifecycle is the same in both frameworks**, so an application reads the same either way:

```
constructed with its configuration   // the board facts go here, and only here
bool init();                         // takes no arguments; false refuses
void shutdown();                     // releases what it holds
```

Start in the order actors were added (a consumer exists before its producer pushes), stop in reverse.

**Wire before starting.** RAMEN links at the point of `>>`, so a `Pusher` connected after a producer's
task begins silently drops everything pushed before the link was made — which reads as a sensor that
never reports.

### Build requirements a component cannot state itself

- **C++20**, because `ramen` does not compile without it. Nothing needs adding for a chip build —
  ESP-IDF compiles C++ at `-std=gnu++2b` for chip targets — but anything built **outside** IDF (a host
  test, a host tool) has to set it itself.
- **LVGL**, for a display. It is **third-party and vendored**, pinned to one version rather than fetched
  from a registry at configure time — a build that reaches the network for a dependency is a build that
  fails on a bench with no wifi. LVGL cannot set its own configuration: it needs an `lv_conf.h` on the
  include path, which the vendoring wrapper (`components/lvgl/`) carries. The wrapper also carries a
  small `Kconfig` that defines the `LV_USE_*` external-decoder symbols (the decoders `n`, their two
  bundled-library `_INTERNAL` toggles `y`): a component manager resolves a board support package's
  optional decoder rules against those symbols before the project is configured, so they must exist
  even though this library builds none of the decoders. **`lvgl_display`
  is what turns that dependency into a screen**: it owns the `lv_display`, the buffer and the `flush_cb`,
  and takes the panel as a sink. So a product that wants one requires `lvgl_display` — whose own
  `REQUIRES lvgl` brings LVGL's headers with it — and the panel driver, which the product names itself.
- Anything else this library needs that no component can state: a config symbol, a compiler flag, a
  partition-table entry. Say it here, because nothing else in the tree carries it.

## Logging

**One seam, and it is `SPIRE_LOGx` from `toolkit`'s `include/logging.hpp`.** On a chip it is
`ESP_LOGx`: a tag, a level, and the timestamp the console already prints. On this machine it is a
`stderr` line of the **same structure** — `I (sensor) sample taken: pm2_5=4` — so a host test asserts on
the line a person reads in the Monitor, rather than on a string that only exists in the test. A unit
that logs therefore has one code path, and the path a test exercises is the path that runs.

```cpp
#include <logging.hpp>

namespace {
constexpr char kTag[] = "sensor";   // the unit's name in the monitor, once, in this file
}

bool Sensor::start() {
    if (!driver_.start()) {
        SPIRE_LOGE(kTag, "driver refused to start");   // refused → the error level
        return false;
    }
    SPIRE_LOGI(kTag, "started");
    return true;
}
```

**The tag names the unit**, not a file, a class or a module: `clock`, `sensor`, `hub`, `storage`. It is
a `static`/anonymous-namespace `constexpr char kTag[]` in the unit's own translation unit, so the
string appears once and cannot drift from the unit it labels.

**Who logs, and who must not:**

- a **driver** never logs. It reports failure by returning `false` — or by a `bool`/`std::optional`
  read — and the unit above it decides what that failure means. A driver that logs has decided for
  every caller, and has done it in the one place a host test cannot see. (A driver's own invariants
  say it: *it reports failure by returning `false`, never by logging*.)
- a **unit** — an actor, a stage, `main/`'s composition — logs its **transitions**, not its chatter.
  One line when it starts, one per event that changed something, and one when it refused.

**Four levels, one meaning each:**

| Macro | When |
| --- | --- |
| `SPIRE_LOGE` | it **refused**: a unit that will not start, a write that failed, a frame that never arrived |
| `SPIRE_LOGW` | it **kept going, but not as asked**: a retry, a fallback, a sample dropped |
| `SPIRE_LOGI` | **a state changed**: started, a sample taken, a session sealed |
| `SPIRE_LOGD` | only useful while debugging; compiled out on the board at the default log level |

**Never log in a loop without a change.** A sensor that prints every poll, at 1 Hz, over a 115200-baud
UART, is a console nobody reads and a board that spends its time formatting text — and the Monitor
window makes the cost visible. Log the event (the sample that was taken, the value that crossed a
threshold), not the poll.

**What this buys the person with the board.** `idf.py monitor` is the window these lines land in, and
the app's **Monitor** tile starts it for the selected application — the same ESP-IDF install Flash
used, so the firmware that prints is the firmware that was installed.

## Not provided

- **A scheduler, a message bus, an event loop.** A `Task` and a `Pusher`, or a `Task` and a mailbox,
  are the whole of the concurrency story, deliberately.
- **A container or a composition helper.** The application owns the composition: the actors, the order
  they start in, and what is wired to what — and every *name* those actors are spawned under. The
  `actors` framework's registry is only the index the scheduler keeps of what it spawned, so a peer
  that cannot be handed a ref can still be found; it is not a place to keep or look up components.
- **Devices and boards.** A **device driver** is a component: one chip, board-neutral, testable on a
  host. A **board** is a composition — pins, bus, addresses, and the wiring between chips — and a
  composition belongs to the application that names the board. So this library ships drivers and seams
  and stays off the shelf; a board support package is never one of its components, and the application
  that owns the board is the one that writes its BSP.
