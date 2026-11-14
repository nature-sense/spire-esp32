// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

// ble's **host test**: the model run against a fake stack, on this machine.
//
// What it proves is the half that must be right regardless of a radio: that a characteristic is
// registered under its service, that start brings the stack up advertising the right service, that
// publish reaches the right handle with the right bytes, and that a peer's write lands on the
// characteristic that owns it - and on no other. What a chip adds, the nimBLE binding in
// `src/ble_nimble.cpp`, is what this test cannot see and does not pretend to.

#include <cstddef>
#include <cstdint>
#include <cstdio>
#include <vector>

#include <ble_host.hpp>
#include "ble.hpp"

namespace {

int failures = 0;

void expect(bool condition, const char* what) {
    if (!condition) {
        std::fprintf(stderr, "FAIL: %s\n", what);
        ++failures;
    }
}

void test_uuid() {
    const ble::Uuid battery = ble::Uuid::from16(0x180F);
    expect(battery.is16(), "a 16-bit uuid knows its width");
    expect(battery.width() == 2, "a 16-bit uuid is two bytes");
    expect(battery.as16() == 0x180F, "a 16-bit uuid round-trips");
    expect(battery == ble::Uuid::from16(0x180F), "the same uuid compares equal");
    expect(battery != ble::Uuid::from16(0x1810), "different uuids differ");

    const std::uint8_t bytes[16] = {0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08,
                                    0x09, 0x0A, 0x0B, 0x0C, 0x0D, 0x0E, 0x0F, 0x10};
    const ble::Uuid vendor = ble::Uuid::from128(bytes);
    expect(!vendor.is16(), "a 128-bit uuid is not 16");
    expect(vendor.width() == 16, "a 128-bit uuid is sixteen bytes");
    expect(vendor == ble::Uuid::from128(bytes), "the same 128-bit uuid compares equal");
    expect(vendor != battery, "a 16- and a 128-bit uuid never compare equal");
}

void test_value() {
    const ble::Value empty;
    expect(empty.empty(), "a default value is empty");
    expect(empty.size() == 0, "a default value has zero size");

    const ble::Value value(std::vector<std::uint8_t>{1, 2, 3});
    expect(!value.empty(), "a value with bytes is not empty");
    expect(value.size() == 3, "a value reports its size");
    expect(value == ble::Value(std::vector<std::uint8_t>{1, 2, 3}), "equal bytes compare equal");
    expect(value != ble::Value(std::vector<std::uint8_t>{1, 2}), "different bytes differ");
}

void test_peripheral_registers() {
    ble::test::FakeHost host;
    ble::Peripheral peripheral(host);

    const ble::Uuid battery_service = ble::Uuid::from16(0x180F);
    const ble::Uuid level = ble::Uuid::from16(0x2A19);
    const ble::Uuid status = ble::Uuid::from16(0x2A1A);

    expect(peripheral.add_characteristic(
               battery_service,
               ble::Characteristic(level, ble::Property::Read | ble::Property::Notify)),
           "a characteristic is added");
    expect(peripheral.add_characteristic(battery_service,
                                         ble::Characteristic(status, ble::Property::Read)),
           "a second characteristic on the same service is added");

    expect(host.services.size() == 1, "one service is registered for two characteristics");
    expect(host.services[0].uuid == battery_service, "the service keeps its uuid");
    expect(host.characteristics.size() == 2, "both characteristics are registered");
    expect(host.characteristics[0].service == host.services[0].handle,
           "a characteristic is registered under its service");
    expect(host.characteristics[0].properties ==
               static_cast<std::uint32_t>(ble::Property::Read | ble::Property::Notify),
           "properties are passed through whole");
    expect(host.subscriptions.size() == 2, "each characteristic subscribes one write callback");
}

void test_start_and_publish() {
    ble::test::FakeHost host;
    ble::Peripheral peripheral(host);

    const ble::Uuid service = ble::Uuid::from16(0x180F);
    const ble::Uuid level = ble::Uuid::from16(0x2A19);
    peripheral.add_characteristic(service, ble::Characteristic(level, ble::Property::Notify));

    expect(peripheral.start("Spire"), "the stack starts");
    expect(host.start_calls.size() == 1, "the stack is brought up once");
    expect(host.start_calls[0].device_name == "Spire", "the device name reaches the stack");
    expect(host.start_calls[0].advertised_service == service, "the first service is advertised");

    const ble::Value value(std::vector<std::uint8_t>{0x63});
    expect(peripheral.publish(level, value), "a known characteristic publishes");
    expect(host.value_calls.size() == 1, "one value reaches the stack");
    expect(host.value_calls[0].characteristic == host.characteristic_handle(level),
           "the value goes to the characteristic's handle");
    expect(host.value_calls[0].notify, "a publish notifies by default");
    expect(host.value_calls[0].data == std::vector<std::uint8_t>{0x63},
           "the bytes arrive unchanged");

    expect(peripheral.publish(level, value, false), "a publish without notify still succeeds");
    expect(!host.value_calls.back().notify, "notify is passed through");

    peripheral.stop();
    expect(host.stop_calls == 1, "stop reaches the stack");
}

struct Written {
    std::uint32_t calls = 0;
    std::vector<std::uint8_t> data;
};

void test_publish_before_start() {
    ble::test::FakeHost host;
    ble::Peripheral peripheral(host);
    const ble::Uuid service = ble::Uuid::from16(0x180F);
    const ble::Uuid level = ble::Uuid::from16(0x2A19);
    peripheral.add_characteristic(service, ble::Characteristic(level, ble::Property::Notify));

    // The model resolves by uuid, not by whether the stack is up: a characteristic is known as soon
    // as it is added. Whether a value can actually be delivered is the host's call, and this fake
    // accepts it.
    expect(peripheral.publish(level, ble::Value(std::vector<std::uint8_t>{1})),
           "publishing resolves a characteristic added before start");
    expect(host.value_calls.size() == 1, "the value reaches the stack before start");
}

void on_level_written(void* context, const std::uint8_t* data, std::size_t size) {
    auto* written = static_cast<Written*>(context);
    ++written->calls;
    written->data.assign(data, data + size);
}

void test_write_routing() {
    ble::test::FakeHost host;
    ble::Peripheral peripheral(host);

    const ble::Uuid service = ble::Uuid::from16(0x180F);
    const ble::Uuid level = ble::Uuid::from16(0x2A19);
    const ble::Uuid control = ble::Uuid::from16(0x2A1A);

    Written level_written;
    ble::Characteristic level_characteristic(level, ble::Property::Write);
    level_characteristic.set_on_write(&on_level_written, &level_written);
    peripheral.add_characteristic(service, level_characteristic);

    Written control_written;
    ble::Characteristic control_characteristic(control, ble::Property::Write);
    control_characteristic.set_on_write(&on_level_written, &control_written);
    peripheral.add_characteristic(service, control_characteristic);

    host.write_to(host.characteristic_handle(level), std::vector<std::uint8_t>{7, 8});
    expect(level_written.calls == 1, "a write reaches the characteristic that owns it");
    expect(level_written.data == std::vector<std::uint8_t>{7, 8},
           "the written bytes arrive whole");
    expect(control_written.calls == 0, "a write reaches no other characteristic");
}

void test_refusals() {
    {
        ble::test::FakeHost host;
        ble::Peripheral peripheral(host);
        expect(!peripheral.start("Spire"), "a peripheral with no characteristics will not start");
        expect(host.start_calls.empty(), "the stack is never asked to start");
    }
    {
        ble::test::FakeHost host;
        ble::Peripheral peripheral(host);
        const ble::Uuid service = ble::Uuid::from16(0x180F);
        const ble::Uuid level = ble::Uuid::from16(0x2A19);
        peripheral.add_characteristic(service, ble::Characteristic(level, ble::Property::Read));
        expect(peripheral.start("Spire"), "the stack starts");
        expect(!peripheral.add_characteristic(
                   service, ble::Characteristic(ble::Uuid::from16(0x2A1A), ble::Property::Read)),
               "a characteristic cannot be added after start");
        expect(!peripheral.start("Again"), "a started peripheral will not start twice");
    }
    {
        ble::test::FakeHost host;
        ble::Peripheral peripheral(host);
        const ble::Uuid service = ble::Uuid::from16(0x180F);
        const ble::Uuid level = ble::Uuid::from16(0x2A19);
        peripheral.add_characteristic(service, ble::Characteristic(level, ble::Property::Read));
        expect(!peripheral.add_characteristic(service,
                                              ble::Characteristic(level, ble::Property::Read)),
               "a duplicate characteristic uuid is refused");
        expect(host.characteristics.size() == 1, "the duplicate never reached the stack");
    }
    {
        ble::test::FakeHost host;
        host.add_service_result = false;
        ble::Peripheral peripheral(host);
        expect(!peripheral.add_characteristic(
                   ble::Uuid::from16(0x180F),
                   ble::Characteristic(ble::Uuid::from16(0x2A19), ble::Property::Read)),
               "a refused service refuses its characteristic");
    }
    {
        ble::test::FakeHost host;
        ble::Peripheral peripheral(host);
        const ble::Uuid service = ble::Uuid::from16(0x180F);
        const ble::Uuid level = ble::Uuid::from16(0x2A19);
        peripheral.add_characteristic(service, ble::Characteristic(level, ble::Property::Notify));
        peripheral.start("Spire");
        expect(!peripheral.publish(ble::Uuid::from16(0x2A1A), ble::Value()),
               "publishing an unknown characteristic is refused");
    }
    {
        ble::test::FakeHost host;
        host.start_result = false;
        ble::Peripheral peripheral(host);
        peripheral.add_characteristic(
            ble::Uuid::from16(0x180F),
            ble::Characteristic(ble::Uuid::from16(0x2A19), ble::Property::Read));
        expect(!peripheral.start("Spire"), "a stack that will not come up reports failure");
        expect(host.stop_calls == 0, "a peripheral that never started is not stopped");
    }
    {
        ble::test::FakeHost host;
        host.set_value_result = false;
        ble::Peripheral peripheral(host);
        const ble::Uuid service = ble::Uuid::from16(0x180F);
        const ble::Uuid level = ble::Uuid::from16(0x2A19);
        peripheral.add_characteristic(service, ble::Characteristic(level, ble::Property::Notify));
        peripheral.start("Spire");
        expect(!peripheral.publish(level, ble::Value()), "a refused value reports failure");
    }
}

}  // namespace

/// **A link is an event, and the product hears it.** The seam carries connect/disconnect because a
/// peripheral's behaviour is usually the link's — this product reads while a phone is listening and
/// stops when it is not — and the model's only job is to pass the event on, unchanged, to the callback
/// the product registered with the context it registered it with.
struct LinkSeen {
    unsigned up = 0;
    unsigned down = 0;
};

void record_link(void* context, bool connected) {
    auto* seen = static_cast<LinkSeen*>(context);
    if (connected) {
        ++seen->up;
    } else {
        ++seen->down;
    }
}

void test_link_events() {
    ble::test::FakeHost host;
    ble::Peripheral peripheral(host);
    const ble::Uuid service = ble::Uuid::from16(0x180F);
    const ble::Uuid level = ble::Uuid::from16(0x2A19);
    peripheral.add_characteristic(service, ble::Characteristic(level, ble::Property::Notify));

    LinkSeen seen;
    peripheral.on_link_change(&record_link, &seen);

    // A peripheral that never started has no link to hear about, so it subscribes nothing.
    expect(host.link_subscription.callback == nullptr, "nothing is subscribed before the stack starts");

    expect(peripheral.start("Spire"), "the stack starts");
    expect(host.link_subscription.callback != nullptr, "the stack is given a link callback");

    host.link(true);
    expect(seen.up == 1 && seen.down == 0, "a connection reaches the product's callback");
    host.link(false);
    expect(seen.up == 1 && seen.down == 1, "and so does a disconnection");
}

int main() {
    test_uuid();
    test_value();
    test_peripheral_registers();
    test_publish_before_start();
    test_start_and_publish();
    test_write_routing();
    test_refusals();
    test_link_events();

    if (failures == 0) {
        std::printf("ble: all checks passed\n");
        return 0;
    }
    std::printf("ble: %d checks failed\n", failures);
    return 1;
}
