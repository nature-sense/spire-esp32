// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

#pragma once

// The real host: the nimBLE stack bound through the `Host` seam.
//
// Declared only when the application enables the nimBLE host (`CONFIG_BT_NIMBLE_ENABLED`), because
// its implementation is the one place this component touches the nimBLE API and FreeRTOS. A host
// test never sees this type: it binds `Host` to a fake instead.

// The guard below is a **configuration** macro, so the configuration is included here rather than
// assumed of whoever included this header. Testing a macro it had not included is a header
// that answers "no such type" to `src/ble_nimble.cpp` — which includes this file first, before
// anything that would have pulled `sdkconfig.h` in — while a translation unit that reached the
// config by another route (an application including a BSP header) sees the full class. The
// declaration then exists for one file and not the other, and the disagreement surfaces as an
// undefined reference to a constructor nobody wrote, which is what the first `idf.py build` with BT
// enabled found.
//
// `ESP_PLATFORM` is what makes this compile in both places. On the chip it is defined, so the real
// configuration is included and the binding is declared. In a host test it is not — there is no
// `sdkconfig.h` beside a fake bus — so the macro stays undefined and the binding is deliberately
// absent, which is what `test/` wants: its `Host` is the fake, and this file's real one is never
// meant to be there.
#if defined(ESP_PLATFORM)
#include "sdkconfig.h"
#endif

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
    void on_link(void* context, LinkCallback callback) override;
    void stop() override;

    /// The binding's state. Public only so this file's static C callbacks - nimBLE is a singleton
    /// and its callbacks are free functions - can name it; nothing outside `ble_nimble.cpp` uses it.
    struct Impl;

private:
    Impl* impl_;
};

}  // namespace ble

#endif  // CONFIG_BT_NIMBLE_ENABLED
