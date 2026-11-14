// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

#pragma once

// The whole of what the framework needs from a BLE stack - the seam.
//
// Narrow on purpose, like a driver's bus: the model above is written against these calls and
// nothing else, which is what lets `test/` compile it against a fake that records calls and
// answers from a script. The real implementation (`NimbleHost`) lives in `src/ble_nimble.cpp` and
// is compiled only for a chip; the model is compiled identically in both places.
//
// `add_service` and `add_characteristic` are called before `start()` and only *record*: the
// nimBLE host requires the whole GATT table up front, so the real implementation registers
// everything inside `start()`. A handle of 0 is a refusal.

#include "ble_uuid.hpp"

#include <cstddef>
#include <cstdint>

namespace ble {

class Host {
public:
    virtual ~Host() = default;

    /// Bring up the stack under `device_name` and advertise `advertised_service`. False when the
    /// stack refused to come up. Advertising follows asynchronously once the stack syncs.
    virtual bool start(const char* device_name, const Uuid& advertised_service) = 0;

    /// Record a GATT service; returns a non-zero handle, 0 when refused.
    virtual std::uint32_t add_service(const Uuid& service) = 0;

    /// Record a characteristic in `service`; returns a non-zero handle, 0 when refused.
    virtual std::uint32_t add_characteristic(std::uint32_t service, const Uuid& uuid,
                                             std::uint32_t properties) = 0;

    /// Set a characteristic's value, notifying subscribers when `notify` is set. False on failure.
    virtual bool set_value(std::uint32_t characteristic, const std::uint8_t* data,
                           std::size_t size, bool notify) = 0;

    /// The callback the host invokes when a peer writes `characteristic`. Runs on the host's own
    /// task, so it must not block.
    using WriteCallback = void (*)(void* context, std::uint32_t characteristic,
                                   const std::uint8_t* data, std::size_t size);
    virtual void on_write(std::uint32_t characteristic, void* context,
                          WriteCallback callback) = 0;

    /// The callback the host invokes when the **link** comes up or goes down — `connected` is the whole
    /// of the event. Runs on the host's own task, so it must not block.
    ///
    /// It is here because a peripheral's behaviour is usually the link's: a product that reads while a
    /// phone is listening and stops when it is not needs to know which of the two happened, and a stack
    /// knows it before anything else in the system does. A model that had to poll for a connection would
    /// be one with no answer until it guessed.
    using LinkCallback = void (*)(void* context, bool connected);
    virtual void on_link(void* context, LinkCallback callback) = 0;

    virtual void stop() = 0;
};

}  // namespace ble
