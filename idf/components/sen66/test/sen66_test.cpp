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

    if (failures != 0) {
        std::printf("%d case(s) failed\n", failures);
        return 1;
    }
    std::printf("ok\n");
    return 0;
}
