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

    // ---- device identity and status -----------------------------------------

    /// The firmware version, one word: the major number in the high byte and the minor in the low.
    struct Version {
        std::uint8_t major = 0;  ///< Firmware major version
        std::uint8_t minor = 0;  ///< Firmware minor version
    };

    /// The device's 32-bit **status word**, decoded into its named flags.
    ///
    /// One bit per flag in the two-word status frame (`sen66_device_status`). The error flags are
    /// **sticky** — they stay set until `read_and_clear_device_status()` or a device reset — while the
    /// fan-speed warning clears with its condition. The reserved bits are not exposed.
    struct DeviceStatus {
        bool fan_error = false;          ///< Fan error
        bool rht_error = false;          ///< RH/T (SHT) sensor error
        bool gas_error = false;          ///< Gas sensor error
        bool co2_1_error = false;        ///< CO₂ sensor 1 error
        bool co2_2_error = false;        ///< CO₂ sensor 2 error
        bool hcho_error = false;         ///< HCHO sensor error
        bool pm_error = false;           ///< Particulate-matter sensor error
        bool fan_speed_warning = false;  ///< Fan-speed warning
    };

    /// The product name: a null-padded 32-byte ASCII string (`0xD014`).
    bool read_product_name(std::array<char, 32>& name);

    /// The product type: a null-padded 32-byte ASCII string (`0xD002`).
    bool read_product_type(std::array<char, 32>& type);

    /// The firmware version (`0xD100`).
    bool read_version(Version& version);

    /// The current device status (`0xD206`); the sticky error flags are left set.
    bool read_device_status(DeviceStatus& status);

    /// The device status **and then clear** every flag (`0xD210`).
    bool read_and_clear_device_status(DeviceStatus& status);

    /// Reset the device — the same effect as a power cycle (`0xD304`); waits out the 1200 ms restart.
    bool reset();

    // ---- raw and number-concentration reads ---------------------------------

    /// The part's **raw** measured values: the un-interpolated climate pair and the raw ticks (`0x0405`).
    struct RawValues {
        float humidity = 0.0f;        ///< Raw relative humidity [%RH] (÷100)
        float temperature = 0.0f;     ///< Raw temperature       [°C]  (÷200)
        std::uint16_t voc_ticks = 0;  ///< Raw VOC ticks, no scale
        std::uint16_t nox_ticks = 0;  ///< Raw NOx ticks, no scale
        std::uint16_t co2_ppm = 0;    ///< Non-interpolated CO₂  [ppm]
    };

    /// Read the raw values (`0x0405`). A channel the part cannot give yet (`0x7FFF`/`0xFFFF`) is
    /// reported as **false**, not as a number — the same rule the heater pair follows.
    bool read_raw_values(RawValues& values);

    /// The part's **number concentrations**: five size channels in particles/cm³, each scaled ÷10.
    struct NumberConcentrations {
        float pm0_5 = 0.0f;   ///< PM0.5   [particles/cm³]
        float pm1_0 = 0.0f;   ///< PM1.0   [particles/cm³]
        float pm2_5 = 0.0f;   ///< PM2.5   [particles/cm³]
        float pm4_0 = 0.0f;   ///< PM4.0   [particles/cm³]
        float pm10_0 = 0.0f;  ///< PM10.0  [particles/cm³]
    };

    /// Read the number concentrations (`0x0316`). A channel the part cannot give yet (`0xFFFF`) is
    /// reported as **false**, not as a number.
    bool read_number_concentrations(NumberConcentrations& values);

    // ---- algorithm tuning ---------------------------------------------------

    /// The six **algorithm tuning** words shared by the VOC and NOx engines (`0x60D0` / `0x60E1`).
    ///
    /// The same six fields for both engines. The defaults shown are the VOC engine's; the part
    /// validates each value, and the configuration is volatile (a reset restores the defaults).
    struct TuningParameters {
        std::int16_t index_offset = 0;                 ///< Typical index (default 100)
        std::int16_t learning_time_offset_hours = 0;   ///< Offset learning time, hours (default 12)
        std::int16_t learning_time_gain_hours = 0;     ///< Gain learning time, hours (default 12)
        std::int16_t gating_max_duration_minutes = 0;  ///< Max gating duration, minutes (default 180)
        std::int16_t std_initial = 0;                  ///< Initial std estimate (default 50)
        std::int16_t gain_factor = 0;                  ///< Gain factor (default 230)
    };

    /// Read the VOC algorithm tuning parameters (`0x60D0`).
    bool read_voc_tuning(TuningParameters& parameters);

    /// Write the VOC algorithm tuning parameters (`0x60D0`) — six checksummed argument words.
    bool write_voc_tuning(const TuningParameters& parameters);

    /// Read the NOx algorithm tuning parameters (`0x60E1`).
    bool read_nox_tuning(TuningParameters& parameters);

    /// Write the NOx algorithm tuning parameters (`0x60E1`) — six checksummed argument words.
    bool write_nox_tuning(const TuningParameters& parameters);

    // ---- CO₂ configuration --------------------------------------------------

    /// Whether the CO₂ sensor's **automatic self-calibration** (ASC) is enabled (`0x6711`). Idle only;
    /// the setting persists across a reset or power cycle.
    bool read_automatic_self_calibration(bool& enabled);

    /// Enable or disable the CO₂ sensor's ASC (`0x6711`). Idle only; persistent.
    bool write_automatic_self_calibration(bool enabled);

    /// The ambient pressure used for CO₂ pressure compensation, in hPa (`0x6720`); 700–1200 hPa,
    /// default 1013. Usable in any state; setting it overrides a sensor altitude.
    bool read_ambient_pressure(std::uint16_t& pressure_hpa);
    bool write_ambient_pressure(std::uint16_t pressure_hpa);

    /// The sensor altitude used for CO₂ pressure compensation, in metres (`0x6736`); 0–3000 m, idle
    /// only, default 0.
    bool read_sensor_altitude(std::uint16_t& altitude_m);
    bool write_sensor_altitude(std::uint16_t altitude_m);

    /// Run the CO₂ sensor's **forced recalibration** (FRC, `0x6707`) against `target_ppm` and return the
    /// correction word. Idle only; the part takes about 500 ms, which this driver waits out before
    /// reading the feedback. The correction is the raw word (FRC [ppm] = value − 0x8000); **`0xFFFF`**
    /// means the recalibration failed and is reported as **false**.
    bool force_co2_recalibration(std::uint16_t target_ppm, std::uint16_t& correction);

    /// Reset the CO₂ sensor's configuration (`0x6754`) — erases its EEPROM settings and the FRC/ASC
    /// history; idle only; waits out the part's 1400 ms. Not the same as `reset()`.
    bool co2_factory_reset();

    // ---- temperature compensation -------------------------------------------

    /// Set one of the five **temperature offset** slots (`0x60B2`): `offset` (÷200 °C), `slope`
    /// (÷10000), `time_constant` (seconds) and `slot` (0..4). Usable in any state; volatile.
    bool write_temperature_offset(std::int16_t offset, std::int16_t slope, std::uint16_t time_constant,
                                  std::uint16_t slot);

    /// Set the RH/T engine's **temperature acceleration** parameters (`0x6100`): `k`, `p`, `t1`, `t2`,
    /// each ÷10. Idle only; volatile.
    bool write_temperature_acceleration(std::uint16_t k, std::uint16_t p, std::uint16_t t1,
                                        std::uint16_t t2);

private:
    BusHandle device_;
};

}  // namespace sen66
