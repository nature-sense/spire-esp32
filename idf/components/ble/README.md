# `ble` — a GATT peripheral over a host seam

`ble` maps one GATT service and its characteristics onto stack handles, routes a peer's write to
the characteristic that owns its UUID, and publishes values as notifications. It is the protocol
layer and **not** an actor: a loop, a mailbox or a trigger drives it, and the `actors` framework
is what wraps it into something schedulable. `#include <ble.hpp>`

## The seam

The model knows nothing of nimBLE or FreeRTOS. It reaches a stack through `ble::Host`
(`ble_host.hpp`) — bring the stack up under a name and one advertised service, record services
and characteristics, set a value, and be told about a write and a link change. The real binding
is `ble::NimbleHost` (`ble_nimble.hpp`), compiled only for a chip and constructed by the
application; `test/` compiles the same model against a fake that records every registration and
plays a peer's write.

`add_service` and `add_characteristic` **record**; `start()` is the one call that registers the
whole table, because nimBLE requires the GATT table up front. A write's callback is set on the
`ble::Characteristic` **before** it is added — `add_characteristic` keeps a copy, so one set
afterwards is never routed.

## How an actor wraps it

An actor that owns the link takes `ble::Host&` as a **constructor argument** — the seam, the way
a driver-wrapping unit takes its bus handle — and holds the peripheral in a
`std::optional<ble::Peripheral>` set with `emplace(host)`:

```cpp
bool Hub::init() {
    sensor_ = registry_.get<messages::SensorInbox>("sensor");
    if (!sensor_.valid()) return false;

    peripheral_.emplace(host_);                       // power-on: the whole table is built here

    ble::Characteristic sample(sample_uuid(), ble::Property::Notify);   // direction: notify
    ble::Characteristic control(control_uuid(), ble::Property::Write);  // direction: write
    control.set_on_write(&Hub::on_control_write, this);                 // before add — it keeps a copy

    const bool added = peripheral_->add_characteristic(service_uuid(), sample) &&
                       peripheral_->add_characteristic(service_uuid(), control);
    if (!added) { peripheral_.reset(); return false; }

    peripheral_->on_link_change(&Hub::on_link, this);
    if (!peripheral_->start(kDeviceName)) { peripheral_.reset(); return false; }
    return true;
}

void Hub::shutdown() {
    if (peripheral_) peripheral_->stop();
    peripheral_.reset();
}
```

The details a fill must not invent, because the composition states them:

- **The table comes from the composition.** `network.ble.service` gives the service `uuid` and
  the device `name`; each characteristic gives its `uuid`, its `direction` and the `messages` it
  carries. `direction: notify` is `ble::Property::Notify`; `direction: write` is
  `ble::Property::Write`. Every characteristic is added under the one service UUID, and
  characteristic UUIDs must be unique across the peripheral — `publish` and the write route
  resolve by UUID alone.
- **A UUID is written in RFC 4122 string order and goes on the air little-endian.**
  `ble::Uuid::from128` takes the 16 bytes in on-air order, which is the string's bytes
  **reversed** — the last pair first. A UUID built in string order never matches the one the
  stack hands back.
- **A callback only posts.** A peer's write and a link event run on the host's own task, so they
  call `self().send(...)` into the actor's mailbox and return; the translation into a command
  happens in `on_message`, on the actor's task. Connected is the composition's start command and
  disconnected its stop; a `notify` message is `publish(uuid, value)` when it arrives; a write
  characteristic's message is posted as the command it names.
- **The radio is the application's.** `main/` constructs the binding (`ble::NimbleHost`) before
  the scheduler so it outlives every actor holding a reference to it, passes it into `spawn`, and
  brings the radio up — the companion chip, the hosted HCI transport,
  `CONFIG_BT_NIMBLE_ENABLED`. Which chip and which transport are board facts.

## Values

A characteristic's value is **opaque bytes** (`ble::Value`). The typed half — building a
FlatBuffers message into a `Value` and reading one back — is `ble_flatbuffers.hpp`, kept apart so
this model needs no FlatBuffers header and runs on a host without it. A message with no on-air
form yet is a buildable `TODO`, not a guessed layout.
