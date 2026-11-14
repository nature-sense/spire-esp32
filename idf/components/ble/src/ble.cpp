// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

// The GATT peripheral model - the half of this component that is a *library*, not a binding.
//
// Nothing here knows nimBLE, FreeRTOS or a board: it talks to `Host` (the seam) and to `Uuid` /
// `Value`. That is why this file compiles identically for a chip and for `test/`, and why a test
// can stand a fake stack behind it.

#include "ble.hpp"

namespace ble {

Peripheral::Peripheral(Host& host) : host_(host) {}

bool Peripheral::add_characteristic(const Uuid& service, const Characteristic& characteristic) {
    if (started_) {
        return false;
    }

    // A UUID identifies a characteristic across the whole peripheral, because `publish` and the
    // write route resolve by it alone. A second one would shadow the first, silently.
    for (const auto& entry : characteristics_) {
        if (entry.uuid == characteristic.uuid()) {
            return false;
        }
    }

    std::uint32_t service_handle = 0;
    for (const auto& entry : services_) {
        if (entry.uuid == service) {
            service_handle = entry.host_handle;
            break;
        }
    }
    if (service_handle == 0) {
        service_handle = host_.add_service(service);
        if (service_handle == 0) {
            return false;
        }
        services_.push_back({service, service_handle});
    }

    const std::uint32_t handle = host_.add_characteristic(service_handle, characteristic.uuid(),
                                                          characteristic.properties());
    if (handle == 0) {
        return false;
    }
    characteristics_.push_back({characteristic.uuid(), handle, characteristic});

    // Route a peer's write for this handle back to `on_host_write`, which owns the dispatch to the
    // characteristic's own callback. `this` is the context: one peripheral, one dispatch table.
    host_.on_write(handle, this, &Peripheral::on_host_write);
    return true;
}

bool Peripheral::start(const char* device_name) {
    if (started_ || services_.empty()) {
        return false;
    }
    // Registered **before** the stack comes up: a phone can connect the moment advertising starts, and a
    // link event that arrived before this line would be one nothing heard.
    host_.on_link(this, &Peripheral::on_host_link);
    if (!host_.start(device_name, services_.front().uuid)) {
        return false;
    }
    started_ = true;
    return true;
}

bool Peripheral::publish(const Uuid& characteristic, const Value& value, bool notify) {
    for (const auto& entry : characteristics_) {
        if (entry.uuid == characteristic) {
            return host_.set_value(entry.host_handle, value.data(), value.size(), notify);
        }
    }
    return false;
}

void Peripheral::stop() {
    if (!started_) {
        return;
    }
    host_.stop();
    started_ = false;
}

void Peripheral::on_host_write(void* context, std::uint32_t characteristic,
                               const std::uint8_t* data, std::size_t size) {
    auto* self = static_cast<Peripheral*>(context);
    if (self == nullptr) {
        return;
    }
    for (const auto& entry : self->characteristics_) {
        if (entry.host_handle == characteristic) {
            const auto callback = entry.definition.on_write();
            if (callback != nullptr) {
                callback(entry.definition.on_write_context(), data, size);
            }
            return;
        }
    }
}

void Peripheral::on_host_link(void* context, bool connected) {
    auto* self = static_cast<Peripheral*>(context);
    if (self == nullptr || self->on_link_ == nullptr) {
        return;
    }
    self->on_link_(self->on_link_context_, connected);
}

}  // namespace ble
