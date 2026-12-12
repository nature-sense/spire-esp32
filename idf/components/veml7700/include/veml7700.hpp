// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

#pragma once

#include <veml7700_bus.hpp>

#include <cstdint>

namespace veml7700 {

/// The Vishay VEML7700 ambient-light sensor, on I²C at the board's address (0x10 on the parts seen
/// so far — the address is the application's, not this file's).
///
/// It is a **raw ALS count** and nothing more: the 16-bit high-resolution ALS output, unscaled. It
/// does not convert to lux, does not split the count per channel, and does not configure gain,
/// integration time, power mode or interrupt thresholds — the part's power-on defaults are assumed,
/// and a read never puts the part into shutdown as a side effect.
///
/// What is fixed here is the structure, and the structure is worth keeping:
///
///  * it owns its **bus handle** and takes no board facts — pins, ports and addresses are the
///    application's to supply, because they are the board's, and a protocol that hardcodes them is
///    a protocol that works on exactly one board. It takes the **handle**, not the address: opening
///    the bus and adding the device at its address is the application's job, and this constructor is
///    handed what comes back from that. A call site passing a bare `0x10` where a handle is wanted
///    does not compile, which is the compiler saying this sentence again;
///  * it names **no actor, no task and no framework type** — a protocol is a library, and what drives
///    it is the product's business;
///  * it reaches the bus through `bus_write` / `bus_read` / `bus_write_read` and nothing else, so it
///    is testable on a host (`test/`) as well as on the chip;
///  * it reports failure by **returning false**, never by logging, so the caller can tell a startup
///    refusal from a reading worth retrying.
class Veml7700 {
public:
    explicit Veml7700(BusHandle device);

    Veml7700(const Veml7700&) = delete;
    Veml7700& operator=(const Veml7700&) = delete;

    /// Read the raw ALS count.
    ///
    /// One exchange: the 16-bit command word `0x04` (the ALS high-resolution output register, address
    /// in the high byte, low byte zero) is written and two bytes are read back in the same
    /// `bus_write_read`. The reply is little-endian on the wire — first byte LSB, second MSB — and
    /// the count is assembled as `lsb | (msb << 8)`.
    ///
    /// Returns `false` when the bus refused the write, refused the read, or returned fewer than two
    /// bytes; `value` is left untouched in that case. A zero is **never** returned in place of a
    /// failed exchange, because zero is a legitimate ALS count (darkness) and must not be
    /// confusable with an absent sensor.
    bool read(std::uint16_t& value);

    /// Whether the device is really there.
    ///
    /// The VEML7700 has no id register to read, so presence is proven by a successful ALS read: the
    /// same one exchange `read()` makes, with the value discarded. A bus that will not answer is
    /// reported the same as an absent part (`false`).
    bool probe();

private:
    BusHandle device_;
};

}  // namespace veml7700
