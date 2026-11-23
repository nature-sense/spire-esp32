// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

#include "veml7700.hpp"
#include <veml7700_bus.hpp>

namespace veml7700 {

namespace {

// The ALS high-resolution output register: address in the high byte, low byte zero. The command
// word is 16-bit and goes on the wire as two bytes, high byte first.
constexpr std::uint8_t kAlsCommandHigh = 0x04;
constexpr std::uint8_t kAlsCommandLow = 0x00;

}  // namespace

Veml7700::Veml7700(BusHandle device) : device_(device) {}

bool Veml7700::read(std::uint16_t& value) {
    const std::uint8_t command[2] = {kAlsCommandHigh, kAlsCommandLow};
    std::uint8_t reply[2] = {0, 0};

    if (!bus_write_read(device_, command, sizeof(command), reply, sizeof(reply))) {
        return false;
    }

    // The reply is little-endian on the wire: first byte LSB, second MSB.
    value = static_cast<std::uint16_t>(static_cast<std::uint16_t>(reply[0]) |
                                       (static_cast<std::uint16_t>(reply[1]) << 8));
    return true;
}

bool Veml7700::probe() {
    std::uint16_t discarded = 0;
    return read(discarded);
}

}  // namespace veml7700
