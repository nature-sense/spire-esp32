// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

#pragma once

// The **fake host** ble's test builds against.
//
// Same interface as the real `ble_host.hpp` - that is the whole contract, and the reason the model
// above it is the same code the firmware runs. Behind it:
//
//   * a **recording**: every service, characteristic, value and write subscription the model made,
//     so a test can assert the exact GATT table rather than only the value published;
//   * a **refusal switch** per call, because the interesting cases are the ones where the stack
//     says no - a full table, a bad handle, a stack that will not come up - and a fake that only
//     says yes could not reach them;
//   * **write injection**: `write_to` plays a peer writing a characteristic, which is the only way
//     to see that a write reaches the callback that owns it and no other.
//
// It includes the real seam by *relative path*, so the interface cannot drift from the one the
// firmware compiles against. Only the implementation below the interface is replaced.

#include "../include/ble_host.hpp"

#include <cstddef>
#include <cstdint>
#include <string>
#include <utility>
#include <vector>

namespace ble {
namespace test {

class FakeHost final : public Host {
public:
    struct ServiceCall {
        Uuid uuid;
        std::uint32_t handle;
    };
    struct CharacteristicCall {
        std::uint32_t service;
        Uuid uuid;
        std::uint32_t properties;
        std::uint32_t handle;
    };
    struct ValueCall {
        std::uint32_t characteristic;
        std::vector<std::uint8_t> data;
        bool notify;
    };
    struct Subscription {
        std::uint32_t characteristic;
        void* context;
        WriteCallback callback;
    };
    struct StartCall {
        std::string device_name;
        Uuid advertised_service;
    };

    bool start(const char* device_name, const Uuid& advertised_service) override {
        start_calls.push_back(
            {device_name != nullptr ? std::string(device_name) : std::string(), advertised_service});
        return start_result;
    }

    std::uint32_t add_service(const Uuid& service) override {
        if (!add_service_result) {
            return 0;
        }
        for (const auto& call : services) {
            if (call.uuid == service) {
                return call.handle;
            }
        }
        const auto handle = ++next_service_handle_;
        services.push_back({service, handle});
        return handle;
    }

    std::uint32_t add_characteristic(std::uint32_t service, const Uuid& uuid,
                                     std::uint32_t properties) override {
        if (!add_characteristic_result) {
            return 0;
        }
        const auto handle = ++next_characteristic_handle_;
        characteristics.push_back({service, uuid, properties, handle});
        return handle;
    }

    bool set_value(std::uint32_t characteristic, const std::uint8_t* data, std::size_t size,
                   bool notify) override {
        if (!set_value_result) {
            return false;
        }
        value_calls.push_back(
            {characteristic, std::vector<std::uint8_t>(data, data + size), notify});
        return true;
    }

    void on_write(std::uint32_t characteristic, void* context, WriteCallback callback) override {
        subscriptions.push_back({characteristic, context, callback});
    }

    void on_link(void* context, LinkCallback callback) override {
        link_subscription = {context, callback};
    }

    /// Play a peer connecting (`connected`) or dropping the link.
    ///
    /// Nothing in the model can make a stack do this — a connection is the *world's* event, not the
    /// model's — so this is the only way a case can see that a link reaches the product's callback.
    void link(bool connected) {
        if (link_subscription.callback != nullptr) {
            link_subscription.callback(link_subscription.context, connected);
        }
    }

    void stop() override { ++stop_calls; }

    /// Play a peer writing `characteristic`: every callback subscribed to it fires, in order.
    void write_to(std::uint32_t characteristic, const std::vector<std::uint8_t>& data) {
        for (const auto& subscription : subscriptions) {
            if (subscription.characteristic == characteristic && subscription.callback != nullptr) {
                subscription.callback(subscription.context, characteristic, data.data(),
                                      data.size());
            }
        }
    }

    /// The handle the model was given for `uuid`, or 0 when it never registered one.
    std::uint32_t characteristic_handle(const Uuid& uuid) const {
        for (const auto& call : characteristics) {
            if (call.uuid == uuid) {
                return call.handle;
            }
        }
        return 0;
    }

    bool start_result = true;
    bool add_service_result = true;
    bool add_characteristic_result = true;
    bool set_value_result = true;

    std::vector<StartCall> start_calls;
    std::vector<ServiceCall> services;
    std::vector<CharacteristicCall> characteristics;
    std::vector<ValueCall> value_calls;
    std::vector<Subscription> subscriptions;
    struct LinkSubscription {
        void* context = nullptr;
        LinkCallback callback = nullptr;
    };
    LinkSubscription link_subscription;
    int stop_calls = 0;

private:
    std::uint32_t next_service_handle_ = 0;
    std::uint32_t next_characteristic_handle_ = 0;
};

}  // namespace test
}  // namespace ble
