// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

#include "sen66.hpp"
#include <sen66_bus.hpp>

#include <cstddef>
#include <cstdint>

namespace sen66 {

// The SEN66's protocol, off Sensirion's own driver (`raspberry-pi-i2c-sen66`, `sen66_i2c.c`). The
// whole of the conversation, as sixteen-bit big-endian command words:
//
//   0x0021           start measurement   no argument; then wait 50 ms before the next command
//   0x0104           stop measurement    then wait 1400 ms — the fan's spin-down
//   0x0202           data ready          one checksummed word back: second byte 0x01 = a sample
//   0x0300           read measurement    nine checksummed words back, in the order decoded below
//   0xD033           serial number       sixteen checksummed words — the part's own identity
//
// Every command is two bytes and no more, and every reply is read as a *second* exchange after the
// write, twenty milliseconds later — the part's own gap, not the caller's convenience. The sixteen-bit
// value scaling is the device's: the masses and both indexes are tenths, humidity hundredths,
// temperature two-hundredths, and CO₂ is already ppm.

constexpr std::uint16_t kCmdStartMeasurement = 0x0021;
constexpr std::uint16_t kCmdStopMeasurement = 0x0104;
constexpr std::uint16_t kCmdDataReady = 0x0202;
constexpr std::uint16_t kCmdReadMeasurement = 0x0300;
constexpr std::uint16_t kCmdReadSerial = 0xD033;

/// The settling intervals the part's own driver waits out, in milliseconds: the loop's two, and the
/// gap between a command and the reply that answers it.
constexpr std::uint32_t kStartDelayMs = 50;
constexpr std::uint32_t kStopDelayMs = 1400;
constexpr std::uint32_t kReplyGapMs = 20;

/// The data-ready word's second byte when a sample is waiting; anything else means nothing to read.
constexpr std::uint8_t kDataReadyFlag = 0x01;

/// Reply sizes on the wire, in bytes — one word for the flag, nine for a sample, sixteen for the
/// serial number.
constexpr std::size_t kDataReadyReplyBytes = 3;
constexpr std::size_t kMeasurementReplyBytes = 27;
constexpr std::size_t kSerialReplyBytes = 48;

/// The scale factors the part reports in: tenths, hundredths, two-hundredths, and none at all.
constexpr float kMassAndIndexScale = 10.0f;
constexpr float kHumidityScale = 100.0f;
constexpr float kTemperatureScale = 200.0f;

static_assert(kSerialReplyBytes == 16 * 3, "a serial number is sixteen checksummed words");
static_assert(kMeasurementReplyBytes == 9 * 3, "a sample is nine checksummed words");

namespace {

/// The Sensirion checksum: CRC-8 with polynomial `x^8 + x^5 + x^4 + 1` (`0x131`, or `0x31` with the
/// leading bit implied), seed `0xFF`, most significant bit first, neither reflected nor finished with a
/// final xor. The device appends it after every sixteen-bit word, so a word is good when its two data
/// bytes compute back to the checksum byte that arrived with them.
constexpr std::uint8_t kCrcPolynomial = 0x31;
constexpr std::uint8_t kCrcSeed = 0xFF;

/// The two bytes of a sixteen-bit word, most significant first — the order the device sends in.
std::uint8_t high_byte(std::uint16_t word) { return static_cast<std::uint8_t>(word >> 8); }
std::uint8_t low_byte(std::uint16_t word) { return static_cast<std::uint8_t>(word & 0xFF); }

bool crc_matches(const std::uint8_t* data, std::size_t len, std::uint8_t checksum) {
    std::uint8_t crc = kCrcSeed;
    for (std::size_t i = 0; i < len; ++i) {
        crc ^= data[i];
        for (int bit = 0; bit < 8; ++bit) {
            crc = (crc & 0x80) ? static_cast<std::uint8_t>((crc << 1) ^ kCrcPolynomial)
                               : static_cast<std::uint8_t>(crc << 1);
        }
    }
    return crc == checksum;
}

/// Whether every three-byte word in `reply` carries its checksum — the whole frame is good, or it is
/// no frame. A single bad word condemns the reply: a value that cannot be trusted is not a value.
bool all_words_valid(const std::uint8_t* reply, std::size_t len) {
    for (std::size_t i = 0; i + 3 <= len; i += 3) {
        if (!crc_matches(reply + i, 2, reply[i + 2])) {
            return false;
        }
    }
    return true;
}

/// The unsigned sixteen-bit word at `index` of a reply — two data bytes, most significant first, then
/// the checksum this driver has already verified.
std::uint16_t word_at(const std::uint8_t* reply, std::size_t index) {
    const std::size_t base = index * 3;
    return static_cast<std::uint16_t>(reply[base] << 8 | reply[base + 1]);
}

/// The same word read as signed — temperature, humidity and both indexes are two's-complement.
std::int16_t signed_word_at(const std::uint8_t* reply, std::size_t index) {
    return static_cast<std::int16_t>(word_at(reply, index));
}

/// Send a sixteen-bit command (big-endian) and take `in_len` bytes back — as **two** exchanges, the
/// way this device reads a register, with the part's own gap between them: the command goes out, the
/// device is given twenty milliseconds to prepare its answer, and the answer is read after a STOP.
///
/// Returns false for a refused write, for a refused read, and for a reply too short — the ways a read
/// of a register fails to be one. A caller retries or gives up on all of them alike, so they are one
/// `false`, not three.
bool command_read(BusHandle device, std::uint16_t command, std::uint8_t* in, std::size_t in_len) {
    const std::uint8_t out[2] = {high_byte(command), low_byte(command)};
    if (!bus_write(device, out, sizeof(out))) {
        return false;
    }
    bus_delay_ms(kReplyGapMs);
    return bus_read(device, in, in_len);
}

}  // namespace

Sen66::Sen66(BusHandle device) : device_(device) {}

bool Sen66::probe() {
    // The serial number: sixteen checksummed words, a 32-byte identity string. This part *has* an
    // identity, so a valid reply is evidence of *which* device answered rather than merely that
    // something did — and a reply with a bad checksum is not that evidence.
    std::uint8_t reply[kSerialReplyBytes] = {};
    if (!command_read(device_, kCmdReadSerial, reply, sizeof(reply))) {
        return false;
    }
    return all_words_valid(reply, sizeof(reply));
}

bool Sen66::start_measurement() {
    // The bare command — two bytes, no argument — and *then* the device's own settling interval is
    // waited out before the next command is allowed to follow.
    const std::uint8_t out[2] = {high_byte(kCmdStartMeasurement), low_byte(kCmdStartMeasurement)};
    if (!bus_write(device_, out, sizeof(out))) {
        return false;
    }
    bus_delay_ms(kStartDelayMs);
    return true;
}

bool Sen66::stop_measurement() {
    const std::uint8_t out[2] = {high_byte(kCmdStopMeasurement), low_byte(kCmdStopMeasurement)};
    if (!bus_write(device_, out, sizeof(out))) {
        return false;
    }
    bus_delay_ms(kStopDelayMs);
    return true;
}

bool Sen66::data_ready() {
    // One checksummed word: a padding byte, then the flag. "Not ready" and "the bus would not answer"
    // both come back false, and the caller's response to either is the same — do not read, try again
    // next tick — so they are one `false` here rather than two.
    std::uint8_t reply[kDataReadyReplyBytes] = {};
    if (!command_read(device_, kCmdDataReady, reply, sizeof(reply))) {
        return false;
    }
    if (!crc_matches(reply, 2, reply[2])) {
        return false;
    }
    return reply[1] == kDataReadyFlag;
}

bool Sen66::read(Measurement& measurement) {
    std::uint8_t reply[kMeasurementReplyBytes] = {};
    if (!command_read(device_, kCmdReadMeasurement, reply, sizeof(reply))) {
        return false;
    }
    if (!all_words_valid(reply, sizeof(reply))) {
        return false;  // a sample that cannot be trusted is not a sample
    }

    // Decode into a local and hand it over only once the whole frame is good, so a failed read never
    // leaves the caller's sample half-written. The order is the driver's, and the scale factors are
    // the device's: the masses and both indexes in tenths, the climate readings in hundredths and
    // two-hundredths, and CO₂ already in ppm.
    Measurement decoded;
    decoded.mass_pm1 = static_cast<float>(word_at(reply, 0)) / kMassAndIndexScale;
    decoded.mass_pm2_5 = static_cast<float>(word_at(reply, 1)) / kMassAndIndexScale;
    decoded.mass_pm4 = static_cast<float>(word_at(reply, 2)) / kMassAndIndexScale;
    decoded.mass_pm10 = static_cast<float>(word_at(reply, 3)) / kMassAndIndexScale;
    decoded.humidity = static_cast<float>(signed_word_at(reply, 4)) / kHumidityScale;
    decoded.temperature = static_cast<float>(signed_word_at(reply, 5)) / kTemperatureScale;
    decoded.voc_index = static_cast<float>(signed_word_at(reply, 6)) / kMassAndIndexScale;
    decoded.nox_index = static_cast<float>(signed_word_at(reply, 7)) / kMassAndIndexScale;
    decoded.co2 = static_cast<float>(word_at(reply, 8));
    measurement = decoded;
    return true;
}

}  // namespace sen66
