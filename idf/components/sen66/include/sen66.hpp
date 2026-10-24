// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

#pragma once

#include <sen66_bus.hpp>

namespace sen66 {

/// A Sensirion **SEN66** environmental sensor — the SEN6x generation's all-in-one part, read by command.
///
/// One sample is everything the device measures: four particulate mass concentrations (PM1.0, PM2.5,
/// PM4.0, PM10) in µg/m³, relative humidity in %RH, temperature in °C, a VOC index, a NOx index and a
/// CO₂ concentration in ppm. Unlike a one-shot sensor it is **stateful** — a sample is produced on
/// *its* clock, not on the caller's, so reading one is a loop: start measuring once, watch for a
/// sample to be ready, then take it. Everything above this layer (a rolling mean, an air-quality
/// index, a decision) is arithmetic on those numbers, done where the clock is.
///
/// What is fixed here is the shape, and the shape is worth keeping:
///
///  * it owns its **bus handle** and takes no board facts — the bus, the address and the pins are the
///    *board's*, supplied by the application. It takes the **handle**, not the address: opening the
///    bus and adding the device at its address is the application's job, and this constructor is
///    handed what comes back from that. The part answers at `0x6B`, and a call site passing a bare
///    `0x6B` where a handle is wanted does not compile, which is the compiler saying this sentence
///    again;
///  * it names **no actor, no task and no framework type** — a protocol is a library, and what drives
///    it is the product's business;
///  * it reaches the bus through `bus_write` / `bus_read` / `bus_write_read` — plus the device's own
///    `bus_delay_ms` — and nothing else, so it is testable on a host (`test/`) as well as on the chip;
///  * it reports failure by **returning false**, never by logging, so the caller can tell a startup
///    refusal from a reading worth retrying.
///
/// A sample is a **single exchanged frame** of nine values — four `uint16` masses, two `int16`
/// climate readings, two `int16` indexes and a `uint16` CO₂ concentration — each carried as a
/// big-endian sixteen-bit word with its own checksum, scaled by the part's own factors; the driver
/// fixes their order and decodes them into the units below. Every word is checksummed, and a frame
/// whose checksum does not match is reported as *no sample*, not as a sample to average. A read is
/// two exchanges rather than one (this device's own framing — see `sen66_bus.hpp`), and the device
/// needs a settling interval after start and stop **and** between a command and its reply, which this
/// driver waits out through the seam rather than by sleeping on its own.
///
/// The **measurement loop** is a state machine, and it is deliberately the caller's to drive: this
/// driver does not hide it behind a single call, because *when* to sample is the product's decision —
/// a one-second poll, a burst on a trigger, a sample per display refresh — and a driver that chose for
/// the product would be one that cannot be asked a different question.
class Sen66 {
public:
    explicit Sen66(BusHandle device);

    Sen66(const Sen66&) = delete;
    Sen66& operator=(const Sen66&) = delete;

    /// One sample: the nine values the device reports, in the driver's order and units.
    struct Measurement {
        float mass_pm1 = 0.0f;     ///< Mass concentration, PM1.0   [µg/m³]
        float mass_pm2_5 = 0.0f;   ///< Mass concentration, PM2.5   [µg/m³]
        float mass_pm4 = 0.0f;     ///< Mass concentration, PM4.0   [µg/m³]
        float mass_pm10 = 0.0f;    ///< Mass concentration, PM10    [µg/m³]
        float humidity = 0.0f;     ///< Relative humidity           [%RH]
        float temperature = 0.0f;  ///< Temperature                 [°C]
        float voc_index = 0.0f;    ///< VOC index                   [0–500]
        float nox_index = 0.0f;    ///< NOx index                   [0–500]
        float co2 = 0.0f;          ///< CO₂ concentration           [ppm]
    };

    /// Whether the sensor is really there: reads its serial number and checks the reply's checksums.
    ///
    /// The part **has** an identity — a per-unit serial number — so a valid reply is evidence that
    /// the device at the address is a SEN66 and not merely *something*. A silent bus, a short reply
    /// and a corrupt one all read **false**: a sensor that will not speak is no more usable than one
    /// that is not fitted.
    bool probe();

    /// Begin measuring, and wait out the device's own settling interval before returning.
    ///
    /// The device then produces a sample every second, and `data_ready()` reports when one is
    /// waiting. Returns **false** when the command was refused. Starting an already-measuring device
    /// is harmless — the command simply restarts the loop.
    bool start_measurement();

    /// Stop measuring, and wait out the device's own settling interval before returning.
    ///
    /// The wait is the long one — the fan has to come down before the part will take the next
    /// command. Returns **false** when the command was refused.
    bool stop_measurement();

    /// Whether a fresh sample is waiting to be read.
    ///
    /// A sample arrives once a second while the device is measuring, so a caller polls this and reads
    /// when it reports one. **False** means "nothing to read this time" — either the device has not
    /// produced its next sample yet or the bus would not answer — and the caller's response to both is
    /// the same: do not read, try again next tick. (A caller that must tell "not ready" from "gone"
    /// apart has `read()`, which fails only on a broken or untrustworthy exchange.)
    bool data_ready();

    /// Take the ready sample into `measurement`, its checksums verified.
    ///
    /// All nine values are decoded in **one** read — the frame carries them together, with a checksum
    /// after each of its nine words. Returns **false** when the exchange failed, when the reply was
    /// too short, or when any word's checksum did not match: a sample that cannot be trusted is not a
    /// sample. On a failed read the caller's `measurement` is left as it was, never half-written. Read
    /// only when `data_ready()` has said so; reading early returns the previous sample, which the
    /// device keeps until the next one replaces it.
    bool read(Measurement& measurement);

private:
    BusHandle device_;
};

}  // namespace sen66
