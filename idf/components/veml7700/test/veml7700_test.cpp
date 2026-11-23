// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

// veml7700's **host test** — the protocol exercised on this machine, with no board and no chip.
//
// `veml7700_bus.hpp` resolves to the fake in this directory, because the seam is included with
// angle brackets and this directory is ahead of the component's `include/` on the include path. So
// this device's real frames go in as *bytes* and what the protocol wrote comes back out. See the
// fake's own comments for the two things it keeps.
//
// The cases below are this device's own, scripted from the VEML7700 datasheet (doc 84286) and the
// user's words:
//
//   * the ALS high-resolution output is command word 0x04 (address in the high byte, low byte zero),
//     written as two bytes high-first, then two bytes read back in the same exchange;
//   * the reply is little-endian on the wire — first byte LSB, second MSB — and the count is
//     `lsb | (msb << 8)`;
//   * a failed exchange returns false and never a count of 0, because 0 is a legitimate ALS count;
//   * and the malformed ones: a short reply, and no reply at all.

#include <veml7700_bus.hpp>
#include "veml7700.hpp"

#include <cstdio>
#include <vector>

namespace {

int failures = 0;

void expect(bool ok, const char* what) {
    if (!ok) {
        std::printf("FAIL %s\n", what);
        ++failures;
    }
}

}  // namespace

int main() {
    // The command word the protocol must write for the ALS high-resolution output: 0x04 in the high
    // byte, 0x00 in the low byte.
    const std::vector<uint8_t> kAlsCommand{0x04, 0x00};

    // --- a real reply: little-endian, LSB first ------------------------------------------------
    {
        veml7700::fake_reset();
        veml7700::Veml7700 device(nullptr);

        // 0x1234 as the part sends it: LSB 0x34 first, then MSB 0x12.
        veml7700::fake_answer({0x34, 0x12});

        std::uint16_t value = 0;
        expect(device.read(value), "read() accepts a two-byte ALS reply");
        expect(value == 0x1234, "read() assembles the count as lsb | (msb << 8)");
        expect(veml7700::fake_written() == kAlsCommand,
               "read() wrote the ALS command word 0x04 0x00");
    }

    // --- a zero count is a real reading, not a failure -----------------------------------------
    {
        veml7700::fake_reset();
        veml7700::Veml7700 device(nullptr);

        veml7700::fake_answer({0x00, 0x00});

        std::uint16_t value = 0xFFFF;
        expect(device.read(value), "read() accepts a zero ALS count");
        expect(value == 0x0000, "read() returns zero for a zero count");
    }

    // --- a full-scale count --------------------------------------------------------------------
    {
        veml7700::fake_reset();
        veml7700::Veml7700 device(nullptr);

        veml7700::fake_answer({0xFF, 0xFF});

        std::uint16_t value = 0;
        expect(device.read(value), "read() accepts a full-scale ALS reply");
        expect(value == 0xFFFF, "read() returns 0xFFFF for a full-scale count");
    }

    // --- a short reply: fewer than two bytes ---------------------------------------------------
    {
        veml7700::fake_reset();
        veml7700::Veml7700 device(nullptr);

        veml7700::fake_answer({0x34});

        std::uint16_t value = 0xBEEF;
        expect(!device.read(value), "read() refuses a short reply");
        expect(value == 0xBEEF, "read() leaves the value untouched on a short reply");
    }

    // --- no reply at all -----------------------------------------------------------------------
    {
        veml7700::fake_reset();
        veml7700::Veml7700 device(nullptr);

        // No frame scripted: the device stays silent.
        std::uint16_t value = 0xBEEF;
        expect(!device.read(value), "read() refuses a silent device");
        expect(value == 0xBEEF, "read() leaves the value untouched when the device is silent");
        expect(veml7700::fake_written() == kAlsCommand,
               "read() still wrote the ALS command word before the silence");
    }

    // --- probe() is a successful ALS read ------------------------------------------------------
    {
        veml7700::fake_reset();
        veml7700::Veml7700 device(nullptr);

        veml7700::fake_answer({0x34, 0x12});
        expect(device.probe(), "probe() accepts a device that answers the ALS read");
        expect(veml7700::fake_written() == kAlsCommand,
               "probe() asked for the ALS register");
    }

    // --- probe() refuses a silent device -------------------------------------------------------
    {
        veml7700::fake_reset();
        veml7700::Veml7700 device(nullptr);

        expect(!device.probe(), "probe() refuses a device that does not answer");
    }

    if (failures != 0) {
        std::printf("%d case(s) failed\n", failures);
        return 1;
    }
    std::printf("ok\n");
    return 0;
}
