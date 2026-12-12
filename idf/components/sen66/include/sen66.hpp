// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

#pragma once

#include <sen66_bus.hpp>

#include <array>
#include <cstddef>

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
/// What is fixed here is the structure, and the structure is worth keeping:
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

    /// One **humidity-sensor measurement taken by the SHT heater**: what the part's own humidity sensor
    /// read at the moment the heater switched off. Scaled exactly like the ambient pair above.
    struct HeaterMeasurement {
        float humidity = 0.0f;     ///< Relative humidity  [%RH]
        float temperature = 0.0f;  ///< Temperature        [°C]
    };

    /// The VOC algorithm's **learning state**: the part's own eight opaque bytes, stored and handed back
    /// unchanged. It is not a reading and has no scale — it is what makes a warm start a warm start.
    struct VocState {
        static constexpr std::size_t kBytes = 8;
        std::array<std::uint8_t, kBytes> bytes{};
    };

    /// Pulse the **SHT heater** — 200 mW for one second — which decontaminates the humidity sensor and
    /// reverses the creep a long spell at high humidity leaves in it.
    ///
    /// **Idle only**: the part will not take it while measuring, so `stop_measurement()` comes first and
    /// `start_measurement()` after. And the heater's own consequence has to fade before the ambient
    /// temperature means anything again — the part's driver asks for **at least twenty seconds** — which
    /// is a wait in the *product's* cycle rather than a gap in an exchange, so this driver does not spend
    /// it: it waits only the twenty-millisecond gap the device needs before its next command, and the
    /// caller owns the rest.
    bool activate_sht_heater();

    /// The humidity sensor's own reading, taken when the last heater pulse finished.
    ///
    /// Valid only after `activate_sht_heater()` and its heating window: that is when the part has a pair
    /// to give. Until then the device answers `0x7FFF` for each value — *unknown*, not a number — and
    /// that is reported as **false** here rather than as 163 °C, because a value the part cannot yet give
    /// is not one to hand on.
    bool read_heater_measurement(HeaterMeasurement& measurement);

    /// Run the part's **fan cleaning**: the fan is driven at maximum speed for ten seconds and then stops
    /// on its own. Idle only, and **at least ten seconds** must pass before measuring again — the same
    /// pattern as the heater's twenty, and the caller's to wait for the same reason.
    bool start_fan_cleaning();

    /// Read the VOC algorithm's **learning state**, so a later boot can hand it back with
    /// `write_voc_state()` instead of spending the week the algorithm needs to learn this room again.
    ///
    /// Available while measuring and while idle (then it is the state the measurement stopped with). The
    /// bytes are the caller's to keep: this driver is handed a bus, not a partition.
    bool read_voc_state(VocState& state);

    /// Give the VOC algorithm its state back. **Idle only**, and it takes effect when the next
    /// measurement starts — in measure mode the part accepts the command and ignores it, which is the
    /// device's own rule rather than one this driver adds.
    bool write_voc_state(const VocState& state);

private:
    BusHandle device_;
};

}  // namespace sen66
