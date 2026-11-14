// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

#pragma once

// A BLE GATT **peripheral**: it maps characteristic UUIDs to stack handles, routes a peer's write
// to the characteristic that owns it, and publishes values as notifications.
//
// It reaches the stack through a `Host` and nothing else, and a characteristic's value is opaque
// bytes here - the FlatBuffers typing is the application's layer on top. It is deliberately
// **not** an actor: it is the protocol layer, and what drives it - a loop, a mailbox, a trigger -
// is the application's business. The `actors` framework is what wraps this into something
// schedulable.

// The seam is included with **angle brackets** on purpose: `test/` puts itself ahead of `include/`
// on the search path, and an angle-bracket include is what that order decides. A quoted one would
// resolve beside this file and always find the real seam, making the host test a firmware build
// with a host compiler.
#include <ble_host.hpp>

#include "ble_uuid.hpp"
#include "ble_value.hpp"

#include <cstddef>
#include <cstdint>
#include <vector>

namespace ble {

/// Characteristic properties, spelled as the GATT core does.
enum Property : std::uint32_t {
    Read = 0x0002,
    WriteNoResponse = 0x0004,
    Write = 0x0008,
    Notify = 0x0010,
};

/// One characteristic of a peripheral's service: what it is, and what the application does when a
/// peer writes it.
class Characteristic {
public:
    Characteristic(Uuid uuid, std::uint32_t properties) : uuid_(uuid), properties_(properties) {}

    const Uuid& uuid() const { return uuid_; }
    std::uint32_t properties() const { return properties_; }

    using OnWrite = void (*)(void* context, const std::uint8_t* data, std::size_t size);

    /// The callback a peer's write routes to, and the argument it is called with. Null means the
    /// characteristic is not meant to be written: the stack still acknowledges the write, and this
    /// model drops it.
    OnWrite on_write() const { return on_write_; }
    void* on_write_context() const { return on_write_context_; }
    void set_on_write(OnWrite fn, void* context) {
        on_write_ = fn;
        on_write_context_ = context;
    }

private:
    Uuid uuid_;
    std::uint32_t properties_;
    OnWrite on_write_ = nullptr;
    void* on_write_context_ = nullptr;
};

/// A GATT peripheral: a device name, services with characteristics, and the host it runs on.
class Peripheral {
public:
    explicit Peripheral(Host& host);

    /// Declare `characteristic` on `service`. Both must be added before `start()`. False when the
    /// host refused either registration. Characteristic UUIDs must be unique across the peripheral:
    /// `publish` and the write route resolve by UUID alone.
    bool add_characteristic(const Uuid& service, const Characteristic& characteristic);

    /// Bring up the stack under `device_name` and advertise the first service added. False when the
    /// stack refused, when nothing was added, or when already started.
    bool start(const char* device_name);

    /// Publish `value` as the named characteristic's value and notify subscribers. False when the
    /// characteristic is unknown or the host refused.
    bool publish(const Uuid& characteristic, const Value& value, bool notify = true);

    /// Be told when a peer **connects or disconnects**. `callback` runs on the host's own task, so it
    /// must not block; one callback per peripheral, and the last one registered is the one called.
    ///
    /// This is what turns a link into a command: the product decides what a connection *means*, and this
    /// layer only says that it happened.
    void on_link_change(Host::LinkCallback callback, void* context) {
        on_link_ = callback;
        on_link_context_ = context;
    }

    /// Stop the stack and release it.
    void stop();

private:
    struct ServiceEntry {
        Uuid uuid;
        std::uint32_t host_handle;
    };
    struct Entry {
        Uuid uuid;
        std::uint32_t host_handle;
        Characteristic definition;
    };

    static void on_host_write(void* context, std::uint32_t characteristic,
                              const std::uint8_t* data, std::size_t size);
    static void on_host_link(void* context, bool connected);

    Host& host_;
    std::vector<ServiceEntry> services_;
    std::vector<Entry> characteristics_;
    Host::LinkCallback on_link_ = nullptr;
    void* on_link_context_ = nullptr;
    bool started_ = false;
};

}  // namespace ble
