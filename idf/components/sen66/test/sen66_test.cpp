// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

// sen66's **host test** — the protocol exercised on this machine, with no board and no chip.
//
// `sen66_bus.hpp` resolves to the fake in this directory, because the seam is included with angle
// brackets and this directory is ahead of the component's `include/` on the include path. So this
// device's real frames go in as *bytes* and what the protocol wrote comes back out. See the fake's own
// comments for the things it keeps.
//
// This device is **stateful**, so the cases below are a loop rather than a set of independent reads:
// start, wait for a sample, take it, stop — and, alongside, the malformed answers a bench teaches you
// to keep: a frame too short, a frame whose checksum does not match, and no answer at all. Those three
// matter most, because they are the ones that only ever happen on a bench.

#include <sen66_bus.hpp>
#include "sen66.hpp"

#include <cmath>
#include <array>
#include <cstdint>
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

/// A sample's values are floats computed from integers, so a value is "the right one" within a
/// tolerance rather than to the last bit.
bool close_to(float value, float expected) {
    return std::fabs(value - expected) < 1e-3f;
}

/// Queue a whole frame as an answer. The frames below are *bytes* — written from the part's driver,
/// with their checksums — which is why the test proves the protocol and not the fixture.
void answer(const std::vector<uint8_t>& frame) {
    sen66::fake_script().push_back(frame);
}

/// The serial-number reply: sixteen checksummed words, the 32-byte string "0123456789AB" padded with
/// zeroes. Each word is `[MSB, LSB, CRC]`, so the frame opens `30 31 C7 | 32 33 7C | ...`. The
/// checksum is the Sensirion CRC-8 — polynomial `0x31`, **init `0xFF`** — computed over every word,
/// which is what makes these frames the device's rather than this test's.
const std::vector<uint8_t> kSerialFrame{
    0x30, 0x31, 0xC7, 0x32, 0x33, 0x7C, 0x34, 0x35, 0x80, 0x36, 0x37, 0x3B,
    0x38, 0x39, 0x49, 0x41, 0x42, 0xA3, 0x00, 0x00, 0x81, 0x00, 0x00, 0x81,
    0x00, 0x00, 0x81, 0x00, 0x00, 0x81, 0x00, 0x00, 0x81, 0x00, 0x00, 0x81,
    0x00, 0x00, 0x81, 0x00, 0x00, 0x81, 0x00, 0x00, 0x81, 0x00, 0x00, 0x81,
};

/// A whole sample: nine values, each one checksummed word, built from clean numbers so the arithmetic
/// is checkable by eye — mass 1.2, 2.5, 4.0, 10.0 µg/m³ (raw 12, 25, 40, 100), humidity 45.67 %RH
/// (4567), temperature 20.0 °C (4000), VOC 123.4 (1234), NOx -5.6 (-56, a signed word) and CO₂ 812 ppm
/// (unsigned, unscaled). Each group is `[MSB, LSB, CRC]`, with the same Sensirion CRC-8.
const std::vector<uint8_t> kSampleFrame{
    0x00, 0x0C, 0xFC, 0x00, 0x19, 0x4A, 0x00, 0x28, 0xBE,
    0x00, 0x64, 0xFE, 0x11, 0xD7, 0x88, 0x0F, 0xA0, 0xE4,
    0x04, 0xD2, 0x64, 0xFF, 0xC8, 0xFE, 0x03, 0x2C, 0x57,
};

}  // namespace

int main() {
    sen66::Sen66 device(nullptr);

    // ---- probe(): the identity -------------------------------------------------
    // The serial number, sixteen checksummed words. The part *has* an identity, so a valid reply says
    // *which* device answered, not merely that something did.
    sen66::fake_reset();
    answer(kSerialFrame);
    expect(device.probe(), "probe() accepts the device's own serial number");
    expect(sen66::fake_written() == std::vector<uint8_t>{0xD0, 0x33},
           "it asked for the serial number");
    expect(sen66::fake_delays() == std::vector<std::uint32_t>{20},
           "it waited the device's 20 ms between the command and its reply");

    // The same frame with one checksum spoiled is no identity at all.
    sen66::fake_reset();
    std::vector<uint8_t> corrupt_serial = kSerialFrame;
    corrupt_serial[2] = 0x00;
    answer(corrupt_serial);
    expect(!device.probe(), "a serial frame with a corrupt checksum reads false");

    // A silent bus is no device.
    sen66::fake_reset();
    expect(!device.probe(), "probe() fails rather than claiming a device that did not answer");

    // ---- start / stop: the bare command and the device's own wait --------------
    sen66::fake_reset();
    expect(device.start_measurement(), "starting the measurement reads true");
    expect(sen66::fake_written() == std::vector<uint8_t>{0x00, 0x21},
           "it sent the start-measurement command and no argument");
    expect(sen66::fake_delays() == std::vector<std::uint32_t>{50},
           "it waited the device's 50 ms after starting");

    // A refused command is a failure, and nothing was waited for.
    sen66::fake_reset();
    sen66::fake_refuse();
    expect(!device.start_measurement(), "a refused start-measurement reads false");
    expect(sen66::fake_delays().empty(), "a refused start-measurement waits for nothing");

    // ---- data_ready(): one checksummed word ------------------------------------
    sen66::fake_reset();
    answer({0x00, 0x01, 0xB0});
    expect(device.data_ready(), "a waiting sample reads ready");
    expect(sen66::fake_written() == std::vector<uint8_t>{0x02, 0x02},
           "it asked the data-ready flag");
    expect(sen66::fake_delays() == std::vector<std::uint32_t>{20},
           "it waited the device's 20 ms before reading the flag");

    sen66::fake_reset();
    answer({0x00, 0x00, 0x81});
    expect(!device.data_ready(), "no sample yet reads not-ready");

    // The word is right and its checksum is not — no answer, not a "ready".
    sen66::fake_reset();
    answer({0x00, 0x01, 0x00});
    expect(!device.data_ready(), "a corrupt data-ready flag reads false");

    sen66::fake_reset();
    expect(!device.data_ready(), "a data-ready flag that never answered reads false");

    // ---- read(): the whole sample ----------------------------------------------
    sen66::fake_reset();
    answer(kSampleFrame);
    sen66::Sen66::Measurement sample;
    expect(device.read(sample), "reading a ready sample reads true");
    expect(sen66::fake_written() == std::vector<uint8_t>{0x03, 0x00},
           "it asked for the measured values");
    expect(sen66::fake_delays() == std::vector<std::uint32_t>{20},
           "it waited the device's 20 ms before reading the sample");
    expect(close_to(sample.mass_pm1, 1.2f), "PM1.0 mass is 1.2 µg/m³");
    expect(close_to(sample.mass_pm2_5, 2.5f), "PM2.5 mass is 2.5 µg/m³");
    expect(close_to(sample.mass_pm4, 4.0f), "PM4.0 mass is 4.0 µg/m³");
    expect(close_to(sample.mass_pm10, 10.0f), "PM10 mass is 10.0 µg/m³");
    expect(close_to(sample.humidity, 45.67f), "humidity is 45.67 %RH");
    expect(close_to(sample.temperature, 20.0f), "temperature is 20.0 °C");
    expect(close_to(sample.voc_index, 123.4f), "the VOC index is 123.4");
    expect(close_to(sample.nox_index, -5.6f), "the NOx index is -5.6, read as a signed word");
    expect(close_to(sample.co2, 812.0f), "CO₂ is 812 ppm, unscaled");

    // A sample whose data is right and whose checksum is not is *no sample* — and the caller's value is
    // left untouched rather than half-decoded.
    sen66::fake_reset();
    std::vector<uint8_t> corrupt_sample = kSampleFrame;
    corrupt_sample[2] = 0x00;
    answer(corrupt_sample);
    sen66::Sen66::Measurement untouched;
    untouched.mass_pm1 = 99.0f;
    expect(!device.read(untouched), "a sample with a corrupt checksum reads false");
    expect(close_to(untouched.mass_pm1, 99.0f), "a failed read leaves the caller's sample untouched");

    // A reply too short to hold a sample...
    sen66::fake_reset();
    answer({0x03});
    expect(!device.read(sample), "a reply too short to hold a sample reads false");

    // ...and no reply at all.
    sen66::fake_reset();
    expect(!device.read(sample), "an exchange that failed reads false");

    // ---- stop ------------------------------------------------------------------
    sen66::fake_reset();
    expect(device.stop_measurement(), "stopping the measurement reads true");
    expect(sen66::fake_written() == std::vector<uint8_t>{0x01, 0x04},
           "it sent the stop-measurement command");
    expect(sen66::fake_delays() == std::vector<std::uint32_t>{1400},
           "it waited the device's 1400 ms spin-down after stopping");

    // ---- the accuracy commands -------------------------------------------------
    // The SHT heater: 200 mW for one second, which decontaminates the humidity sensor and reverses the
    // creep a long spell at high humidity leaves in it. Idle only, and the twenty seconds after it are
    // the *product's* wait, not the driver's — so the driver waits only the part's reply gap.
    sen66::fake_reset();
    expect(device.activate_sht_heater(), "activating the SHT heater reads true");
    expect(sen66::fake_written() == std::vector<uint8_t>{0x67, 0x65},
           "it sent the activate-SHT-heater command");
    expect(sen66::fake_delays() == std::vector<std::uint32_t>{20},
           "it waited the device's 20 ms before the next command");

    // The pair the humidity sensor took as the heater switched off — the same two words the ambient
    // sample carries, because it is the same sensor at the same scales: 45.67 %RH and 20.0 °C.
    sen66::fake_reset();
    answer({0x11, 0xD7, 0x88, 0x0F, 0xA0, 0xE4});
    sen66::Sen66::HeaterMeasurement heater;
    expect(device.read_heater_measurement(heater), "the heater's own pair reads true");
    expect(sen66::fake_written() == std::vector<uint8_t>{0x67, 0x90},
           "it asked for the SHT heater measurements");
    expect(close_to(heater.humidity, 45.67f), "the heater humidity is 45.67 %RH");
    expect(close_to(heater.temperature, 20.0f), "the heater temperature is 20.0 °C");

    // Before the heating has finished the part answers `0x7FFF` for both — "not available", not a pair —
    // and 32767 / 200 is a temperature no room has. That is no reading, and the caller keeps its own.
    sen66::fake_reset();
    answer({0x7F, 0xFF, 0x8F, 0x7F, 0xFF, 0x8F});
    heater.humidity = 99.0f;
    expect(!device.read_heater_measurement(heater), "an unavailable heater pair reads false");
    expect(close_to(heater.humidity, 99.0f), "and leaves the caller's pair untouched");

    // The fan cleaning: the fan at maximum for ten seconds, then the part stops it on its own.
    sen66::fake_reset();
    expect(device.start_fan_cleaning(), "starting the fan cleaning reads true");
    expect(sen66::fake_written() == std::vector<uint8_t>{0x56, 0x07},
           "it sent the fan-cleaning command");
    expect(sen66::fake_delays() == std::vector<std::uint32_t>{20},
           "it waited the device's 20 ms before the next command");

    // ---- the VOC algorithm's state ---------------------------------------------
    // Four checksummed words out: the eight bytes a warm start is made of, in the order the part sends
    // them. This is what makes a booted device skip the week the algorithm spends learning a room.
    sen66::fake_reset();
    answer({0x12, 0x34, 0x37, 0x56, 0x78, 0x7D, 0x9A, 0xBC, 0xE0, 0xDE, 0xF0, 0xAA});
    sen66::Sen66::VocState state;
    expect(device.read_voc_state(state), "the VOC algorithm state reads true");
    expect(sen66::fake_written() == std::vector<uint8_t>{0x61, 0x81},
           "it asked for the VOC algorithm state");
    expect(state.bytes ==
               std::array<std::uint8_t, 8>{0x12, 0x34, 0x56, 0x78, 0x9A, 0xBC, 0xDE, 0xF0},
           "the state is the eight data bytes, with their checksums left on the wire");

    // A state whose word does not check is no state — and the caller's is not half-overwritten.
    sen66::fake_reset();
    answer({0x12, 0x34, 0x00, 0x56, 0x78, 0x7D, 0x9A, 0xBC, 0xE0, 0xDE, 0xF0, 0xAA});
    expect(!device.read_voc_state(state), "a corrupt VOC state reads false");
    expect(state.bytes ==
               std::array<std::uint8_t, 8>{0x12, 0x34, 0x56, 0x78, 0x9A, 0xBC, 0xDE, 0xF0},
           "a failed read leaves the caller's state untouched");

    // Writing it back is the same command word with the eight bytes as its argument: each two-byte word
    // carries its own checksum, and the command word does not — fourteen bytes on the wire, twelve of
    // information. No reply, so no gap after it.
    sen66::fake_reset();
    expect(device.write_voc_state(state), "writing the VOC state reads true");
    expect(sen66::fake_written() ==
               std::vector<uint8_t>{0x61, 0x81, 0x12, 0x34, 0x37, 0x56, 0x78,
                                    0x7D, 0x9A, 0xBC, 0xE0, 0xDE, 0xF0, 0xAA},
           "it sent the command and the four checksummed words");
    expect(sen66::fake_delays().empty(), "and waited for nothing, because nothing answers");

    // ---- device identity and status --------------------------------------------
    // The product name and product type are the part's own 32-byte ASCII strings, each sixteen
    // checksummed words. The serial names *which* part answered; these name *what* it is.
    sen66::fake_reset();
    answer({0x53, 0x45, 0x83, 0x4E, 0x36, 0x06, 0x36, 0x00, 0x69, 0x00, 0x00, 0x81,
            0x00, 0x00, 0x81, 0x00, 0x00, 0x81, 0x00, 0x00, 0x81, 0x00, 0x00, 0x81,
            0x00, 0x00, 0x81, 0x00, 0x00, 0x81, 0x00, 0x00, 0x81, 0x00, 0x00, 0x81,
            0x00, 0x00, 0x81, 0x00, 0x00, 0x81, 0x00, 0x00, 0x81, 0x00, 0x00, 0x81});
    std::array<char, 32> product_name{};
    expect(device.read_product_name(product_name), "the product name reads true");
    expect(sen66::fake_written() == std::vector<uint8_t>{0xD0, 0x14},
           "it asked for the product name");
    expect(product_name[0] == 'S' && product_name[1] == 'E' && product_name[2] == 'N' &&
               product_name[3] == '6' && product_name[4] == '6' && product_name[5] == '\0',
           "the product name is the 32-byte string with its checksums stripped");

    sen66::fake_reset();
    answer({0x53, 0x45, 0x83, 0x4E, 0x36, 0x06, 0x58, 0x00, 0x51, 0x00, 0x00, 0x81,
            0x00, 0x00, 0x81, 0x00, 0x00, 0x81, 0x00, 0x00, 0x81, 0x00, 0x00, 0x81,
            0x00, 0x00, 0x81, 0x00, 0x00, 0x81, 0x00, 0x00, 0x81, 0x00, 0x00, 0x81,
            0x00, 0x00, 0x81, 0x00, 0x00, 0x81, 0x00, 0x00, 0x81, 0x00, 0x00, 0x81});
    std::array<char, 32> product_type{};
    expect(device.read_product_type(product_type), "the product type reads true");
    expect(sen66::fake_written() == std::vector<uint8_t>{0xD0, 0x02},
           "it asked for the product type");
    expect(product_type[2] == 'N' && product_type[3] == '6' && product_type[4] == 'X',
           "the product type is the 32-byte string with its checksums stripped");

    // The firmware version: one checksummed word, major in the high byte and minor in the low.
    sen66::fake_reset();
    answer({0x02, 0x05, 0xAD});
    sen66::Sen66::Version version;
    expect(device.read_version(version), "the firmware version reads true");
    expect(sen66::fake_written() == std::vector<uint8_t>{0xD1, 0x00},
           "it asked for the firmware version");
    expect(version.major == 2 && version.minor == 5, "the version is 2.5 from one word");

    // The device status: two checksummed words, packed big-endian into the 32-bit flag word. Here the
    // fan error (bit 4) and the fan-speed warning (bit 21) are set — one bit in each word, so the
    // high-word/low-word assembly is exercised.
    sen66::fake_reset();
    answer({0x00, 0x20, 0x07, 0x00, 0x10, 0xC2});
    sen66::Sen66::DeviceStatus status;
    expect(device.read_device_status(status), "the device status reads true");
    expect(sen66::fake_written() == std::vector<uint8_t>{0xD2, 0x06},
           "it asked for the device status");
    expect(status.fan_error && status.fan_speed_warning && !status.pm_error && !status.co2_1_error,
           "the flags are decoded from both status words");

    // Read-and-clear is the same frame from the same decoding, under its own command word.
    sen66::fake_reset();
    answer({0x00, 0x20, 0x07, 0x00, 0x10, 0xC2});
    sen66::Sen66::DeviceStatus cleared;
    expect(device.read_and_clear_device_status(cleared), "the read-and-clear status reads true");
    expect(sen66::fake_written() == std::vector<uint8_t>{0xD2, 0x10},
           "it asked to read and clear the device status");
    expect(cleared.fan_error && cleared.fan_speed_warning,
           "read-and-clear decodes the flags before clearing them");

    // The reset: the bare command, then the part's own 1200 ms restart.
    sen66::fake_reset();
    expect(device.reset(), "the device reset reads true");
    expect(sen66::fake_written() == std::vector<uint8_t>{0xD3, 0x04},
           "it sent the device-reset command");
    expect(sen66::fake_delays() == std::vector<std::uint32_t>{1200},
           "it waited the part's 1200 ms restart after resetting");

    // ---- raw and number-concentration reads ------------------------------------
    // The raw values: the un-interpolated climate pair (÷100 and ÷200) and the raw VOC/NOx/CO₂ ticks
    // with no scale. Raw humidity 4567 → 45.67 %RH, temperature 4000 → 20.0 °C, VOC 0x1234, NOx 0x00AB,
    // CO₂ 0x032C = 812 ppm.
    sen66::fake_reset();
    answer({0x11, 0xD7, 0x88, 0x0F, 0xA0, 0xE4, 0x12, 0x34, 0x37, 0x00, 0xAB, 0x97,
            0x03, 0x2C, 0x57});
    sen66::Sen66::RawValues raw;
    expect(device.read_raw_values(raw), "the raw values read true");
    expect(sen66::fake_written() == std::vector<uint8_t>{0x04, 0x05},
           "it asked for the raw values");
    expect(close_to(raw.humidity, 45.67f), "the raw humidity is 45.67 %RH");
    expect(close_to(raw.temperature, 20.0f), "the raw temperature is 20.0 °C");
    expect(raw.voc_ticks == 0x1234, "the raw VOC ticks are unscaled");
    expect(raw.nox_ticks == 0x00AB, "the raw NOx ticks are unscaled");
    expect(raw.co2_ppm == 0x032C, "the raw CO₂ is 812 ppm, unscaled");

    // A raw channel that is not available yet (0xFFFF here, for CO₂) is no reading.
    sen66::fake_reset();
    answer({0x11, 0xD7, 0x88, 0x0F, 0xA0, 0xE4, 0x12, 0x34, 0x37, 0x00, 0xAB, 0x97,
            0xFF, 0xFF, 0xAC});
    raw.co2_ppm = 99;
    expect(!device.read_raw_values(raw), "a raw value that is not available yet reads false");
    expect(raw.co2_ppm == 99, "and leaves the caller's raw values untouched");

    // The number concentrations: five unsigned words, each scaled ÷10; raw 1234 → 123.4 particles/cm³,
    // and so on up through 5678 → 567.8.
    sen66::fake_reset();
    answer({0x04, 0xD2, 0x64, 0x09, 0x29, 0x4C, 0x0D, 0x80, 0xBB, 0x11, 0xD7, 0x88,
            0x16, 0x2E, 0x2C});
    sen66::Sen66::NumberConcentrations counts;
    expect(device.read_number_concentrations(counts), "the number concentrations read true");
    expect(sen66::fake_written() == std::vector<uint8_t>{0x03, 0x16},
           "it asked for the number concentrations");
    expect(close_to(counts.pm0_5, 123.4f), "PM0.5 number concentration is 123.4 particles/cm³");
    expect(close_to(counts.pm1_0, 234.5f), "PM1.0 number concentration is 234.5 particles/cm³");
    expect(close_to(counts.pm2_5, 345.6f), "PM2.5 number concentration is 345.6 particles/cm³");
    expect(close_to(counts.pm4_0, 456.7f), "PM4.0 number concentration is 456.7 particles/cm³");
    expect(close_to(counts.pm10_0, 567.8f), "PM10 number concentration is 567.8 particles/cm³");

    // A channel that is unknown (0xFFFF) is no reading — 6553.5 particles/cm³ is the sentinel, not a
    // concentration.
    sen66::fake_reset();
    answer({0x04, 0xD2, 0x64, 0x09, 0x29, 0x4C, 0x0D, 0x80, 0xBB, 0x11, 0xD7, 0x88,
            0xFF, 0xFF, 0xAC});
    expect(!device.read_number_concentrations(counts),
           "a number concentration that is unknown reads false");

    // ---- algorithm tuning: the six-word VOC and NOx engines --------------------
    // Read: six signed words in the order both commands share — index offset, offset and gain learning
    // hours, gating max minutes, initial std, gain factor. These are the VOC defaults (100, 12, 12,
    // 180, 50, 230).
    sen66::fake_reset();
    answer({0x00, 0x64, 0xFE, 0x00, 0x0C, 0xFC, 0x00, 0x0C, 0xFC, 0x00, 0xB4, 0xFA,
            0x00, 0x32, 0x26, 0x00, 0xE6, 0xE6});
    sen66::Sen66::TuningParameters tuning;
    expect(device.read_voc_tuning(tuning), "the VOC tuning parameters read true");
    expect(sen66::fake_written() == std::vector<uint8_t>{0x60, 0xD0},
           "it asked for the VOC tuning parameters");
    expect(tuning.index_offset == 100 && tuning.learning_time_offset_hours == 12 &&
               tuning.learning_time_gain_hours == 12 && tuning.gating_max_duration_minutes == 180 &&
               tuning.std_initial == 50 && tuning.gain_factor == 230,
           "the six VOC tuning fields are decoded in order");

    // Write: the same command word with six checksummed argument words — twenty bytes on the wire —
    // then the part's 20 ms reply gap.
    sen66::fake_reset();
    expect(device.write_voc_tuning(tuning), "writing the VOC tuning parameters reads true");
    expect(sen66::fake_written() ==
               std::vector<uint8_t>{0x60, 0xD0, 0x00, 0x64, 0xFE, 0x00, 0x0C, 0xFC,
                                    0x00, 0x0C, 0xFC, 0x00, 0xB4, 0xFA, 0x00, 0x32,
                                    0x26, 0x00, 0xE6, 0xE6},
           "it sent the command and the six checksummed tuning words");
    expect(sen66::fake_delays() == std::vector<std::uint32_t>{20},
           "it waited the part's 20 ms reply gap after the tuning write");

    // The NOx engine is the same six fields under its own command word.
    sen66::fake_reset();
    answer({0x00, 0xC8, 0x7F, 0x00, 0x18, 0x7B, 0x00, 0x18, 0x7B, 0x01, 0x68, 0x77,
            0x00, 0x4B, 0x56, 0x00, 0xE6, 0xE6});
    expect(device.read_nox_tuning(tuning), "the NOx tuning parameters read true");
    expect(sen66::fake_written() == std::vector<uint8_t>{0x60, 0xE1},
           "it asked for the NOx tuning parameters");
    expect(tuning.index_offset == 200 && tuning.gating_max_duration_minutes == 360 &&
               tuning.std_initial == 75,
           "the six NOx tuning fields are decoded in order");

    sen66::fake_reset();
    expect(device.write_nox_tuning(tuning), "writing the NOx tuning parameters reads true");
    expect(sen66::fake_written() ==
               std::vector<uint8_t>{0x60, 0xE1, 0x00, 0xC8, 0x7F, 0x00, 0x18, 0x7B,
                                    0x00, 0x18, 0x7B, 0x01, 0x68, 0x77, 0x00, 0x4B,
                                    0x56, 0x00, 0xE6, 0xE6},
           "it sent the NOx command and the six checksummed tuning words");

    // ---- CO₂ configuration -----------------------------------------------------
    // ASC: one checksummed word, a padding high byte then the status (0x01 enabled / 0x00 disabled).
    sen66::fake_reset();
    answer({0x00, 0x01, 0xB0});
    bool asc_enabled = false;
    expect(device.read_automatic_self_calibration(asc_enabled), "the ASC state reads true");
    expect(sen66::fake_written() == std::vector<uint8_t>{0x67, 0x11},
           "it asked for the CO₂ automatic self-calibration state");
    expect(asc_enabled, "ASC reads enabled from the 0x01 status byte");

    sen66::fake_reset();
    answer({0x00, 0x00, 0x81});
    expect(device.read_automatic_self_calibration(asc_enabled) && !asc_enabled,
           "ASC reads disabled from the 0x00 status byte");

    sen66::fake_reset();
    expect(device.write_automatic_self_calibration(true), "enabling ASC writes true");
    expect(sen66::fake_written() == std::vector<uint8_t>{0x67, 0x11, 0x00, 0x01, 0xB0},
           "it sent the ASC command with the enable word (0x0001) checksummed");
    expect(sen66::fake_delays() == std::vector<std::uint32_t>{20},
           "it waited the 20 ms reply gap after the ASC write");

    sen66::fake_reset();
    expect(device.write_automatic_self_calibration(false), "disabling ASC writes true");
    expect(sen66::fake_written() == std::vector<uint8_t>{0x67, 0x11, 0x00, 0x00, 0x81},
           "it sent the ASC command with the disable word (0x0000) checksummed");

    // Ambient pressure: one word in hPa, get and set.
    sen66::fake_reset();
    answer({0x03, 0xF5, 0xDB});
    std::uint16_t pressure = 0;
    expect(device.read_ambient_pressure(pressure), "the ambient pressure reads true");
    expect(sen66::fake_written() == std::vector<uint8_t>{0x67, 0x20},
           "it asked for the ambient pressure");
    expect(pressure == 1013, "the ambient pressure is 1013 hPa");

    sen66::fake_reset();
    expect(device.write_ambient_pressure(1013), "writing the ambient pressure reads true");
    expect(sen66::fake_written() == std::vector<uint8_t>{0x67, 0x20, 0x03, 0xF5, 0xDB},
           "it sent the pressure command with the hPa word checksummed");
    expect(sen66::fake_delays() == std::vector<std::uint32_t>{20},
           "it waited the 20 ms reply gap after the pressure write");

    // Sensor altitude: one word in metres, get and set.
    sen66::fake_reset();
    answer({0x01, 0xF4, 0x33});
    std::uint16_t altitude = 0;
    expect(device.read_sensor_altitude(altitude), "the sensor altitude reads true");
    expect(sen66::fake_written() == std::vector<uint8_t>{0x67, 0x36},
           "it asked for the sensor altitude");
    expect(altitude == 500, "the sensor altitude is 500 m");

    sen66::fake_reset();
    expect(device.write_sensor_altitude(500), "writing the sensor altitude reads true");
    expect(sen66::fake_written() == std::vector<uint8_t>{0x67, 0x36, 0x01, 0xF4, 0x33},
           "it sent the altitude command with the metre word checksummed");
    expect(sen66::fake_delays() == std::vector<std::uint32_t>{20},
           "it waited the 20 ms reply gap after the altitude write");

    // Forced CO₂ recalibration: the command and the target word, then the part's ~500 ms run, then one
    // checksummed correction word. Feedback 0x8032 carries FRC = 0x8032 - 0x8000 = 50 ppm.
    sen66::fake_reset();
    answer({0x80, 0x32, 0x05});
    std::uint16_t correction = 0;
    expect(device.force_co2_recalibration(420, correction), "the forced recalibration reads true");
    expect(sen66::fake_written() == std::vector<uint8_t>{0x67, 0x07, 0x01, 0xA4, 0x4D},
           "it sent the FRC command with the 420 ppm target word checksummed");
    expect(sen66::fake_delays() == std::vector<std::uint32_t>{500},
           "it waited the part's 500 ms recalibration before reading the correction");
    expect(correction == 0x8032, "the correction is the raw feedback word");

    // A failed recalibration comes back as 0xFFFF — no correction, false.
    sen66::fake_reset();
    answer({0xFF, 0xFF, 0xAC});
    correction = 0x1234;
    expect(!device.force_co2_recalibration(420, correction),
           "a failed forced recalibration reads false");
    expect(correction == 0x1234, "and leaves the caller's correction untouched");

    // The CO₂ sensor factory reset: the bare command, then the part's own 1400 ms.
    sen66::fake_reset();
    expect(device.co2_factory_reset(), "the CO₂ factory reset reads true");
    expect(sen66::fake_written() == std::vector<uint8_t>{0x67, 0x54},
           "it sent the CO₂ factory-reset command");
    expect(sen66::fake_delays() == std::vector<std::uint32_t>{1400},
           "it waited the part's 1400 ms after the CO₂ factory reset");

    // ---- temperature compensation ---------------------------------------------
    // Temperature offset: four argument words — a negative offset (sign preserved as two's complement),
    // the slope ÷10000, the time constant in seconds and the slot.
    sen66::fake_reset();
    expect(device.write_temperature_offset(-40, 1000, 300, 2),
           "writing the temperature offset reads true");
    expect(sen66::fake_written() ==
               std::vector<uint8_t>{0x60, 0xB2, 0xFF, 0xD8, 0xBD, 0x03, 0xE8, 0xD4,
                                    0x01, 0x2C, 0x8E, 0x00, 0x02, 0xE3},
           "it sent the offset command and four checksummed words, the offset as two's complement");
    expect(sen66::fake_delays() == std::vector<std::uint32_t>{20},
           "it waited the 20 ms reply gap after the offset write");

    // Temperature acceleration: four unsigned words (k, p, t1, t2), each ÷10.
    sen66::fake_reset();
    expect(device.write_temperature_acceleration(1, 1, 1, 1),
           "writing the temperature acceleration reads true");
    expect(sen66::fake_written() ==
               std::vector<uint8_t>{0x61, 0x00, 0x00, 0x01, 0xB0, 0x00, 0x01, 0xB0,
                                    0x00, 0x01, 0xB0, 0x00, 0x01, 0xB0},
           "it sent the acceleration command and four checksummed words");
    expect(sen66::fake_delays() == std::vector<std::uint32_t>{20},
           "it waited the 20 ms reply gap after the acceleration write");

    // A refused write is a failure on a setter too.
    sen66::fake_reset();
    sen66::fake_refuse();
    expect(!device.write_temperature_acceleration(1, 1, 1, 1),
           "a refused acceleration write reads false");

    if (failures != 0) {
        std::printf("%d case(s) failed\n", failures);
        return 1;
    }
    std::printf("ok\n");
    return 0;
}
