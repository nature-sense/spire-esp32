// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

#pragma once

// The real host: the nimBLE stack bound through the `Host` seam.
//
// Declared only when the application enables the nimBLE host (`CONFIG_BT_NIMBLE_ENABLED`), because
// its implementation is the one place this component touches the nimBLE API and FreeRTOS. A host
// test never sees this type: it binds `Host` to a fake instead.

#include "ble_host.hpp"

#if defined(CONFIG_BT_NIMBLE_ENABLED)

namespace ble {

class NimbleHost final : public Host {
public:
    NimbleHost();
    ~NimbleHost() override;
    NimbleHost(const NimbleHost&) = delete;
    NimbleHost& operator=(const NimbleHost&) = delete;

    bool start(const char* device_name, const Uuid& advertised_service) override;
    std::uint32_t add_service(const Uuid& service) override;
    std::uint32_t add_characteristic(std::uint32_t service, const Uuid& uuid,
                                     std::uint32_t properties) override;
    bool set_value(std::uint32_t characteristic, const std::uint8_t* data,
                   std::size_t size, bool notify) override;
    void on_write(std::uint32_t characteristic, void* context, WriteCallback callback) override;
    void stop() override;

    /// The binding's state. Public only so this file's static C callbacks - nimBLE is a singleton
    /// and its callbacks are free functions - can name it; nothing outside `ble_nimble.cpp` uses it.
    struct Impl;

private:
    Impl* impl_;
};

}  // namespace ble

#endif  // CONFIG_BT_NIMBLE_ENABLED
