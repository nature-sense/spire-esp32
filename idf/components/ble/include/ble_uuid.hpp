// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

#pragma once

// A Bluetooth UUID - the key GATT uses to name services and characteristics.
//
// Two widths exist and they are not interchangeable: a 16-bit SIG-assigned UUID (0x180F, the
// Battery service) and a 128-bit one (any vendor-specific service). This type keeps both and can
// tell them apart, which is what lets two characteristics named by UUID be matched exactly rather
// than by a string someone normalised.

#include <array>
#include <cstddef>
#include <cstdint>

namespace ble {

class Uuid {
public:
    /// A 16-bit SIG UUID. Stored little-endian, as it goes on the air.
    static Uuid from16(std::uint16_t value) {
        Uuid u;
        u.width_ = 2;
        u.bytes_[0] = static_cast<std::uint8_t>(value & 0xFFu);
        u.bytes_[1] = static_cast<std::uint8_t>((value >> 8) & 0xFFu);
        return u;
    }

    /// A 128-bit UUID from its 16 bytes, in on-the-air (little-endian) order.
    static Uuid from128(const std::uint8_t* bytes) {
        Uuid u;
        u.width_ = 16;
        for (std::size_t i = 0; i < 16; ++i) {
            u.bytes_[i] = bytes[i];
        }
        return u;
    }

    /// The UUID's width in bytes: 2 or 16.
    std::size_t width() const { return width_; }
    bool is16() const { return width_ == 2; }

    /// The 16-bit value, valid only when `is16()`.
    std::uint16_t as16() const {
        return static_cast<std::uint16_t>(bytes_[0]) |
               (static_cast<std::uint16_t>(bytes_[1]) << 8);
    }

    /// The bytes, little-endian, `width()` long.
    const std::uint8_t* bytes() const { return bytes_.data(); }

    bool operator==(const Uuid& other) const {
        if (width_ != other.width_) {
            return false;
        }
        for (std::size_t i = 0; i < width_; ++i) {
            if (bytes_[i] != other.bytes_[i]) {
                return false;
            }
        }
        return true;
    }
    bool operator!=(const Uuid& other) const { return !(*this == other); }

private:
    std::array<std::uint8_t, 16> bytes_{};
    std::size_t width_ = 0;
};

}  // namespace ble
