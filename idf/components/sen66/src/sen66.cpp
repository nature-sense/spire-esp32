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
//   0x6765           activate SHT heater 200 mW for 1 s; idle only; wait 20 s before measuring
//   0x6790           heater measurement  two checksummed words: the SHT pair, taken as it switched off
//   0x5607           fan cleaning        the fan at maximum for 10 s; idle only; wait 10 s after
//   0x6181           VOC algorithm state four checksummed words out, four back in — the same word both
//                                       ways, because the part names a register once
//
// Every command is two bytes and no more, and every reply is read as a *second* exchange after the
// write, twenty milliseconds later — the part's own gap, not the caller's convenience. The sixteen-bit
// value scaling is the device's: the masses and both indexes are tenths, humidity hundredths,
// temperature two-hundredths, and CO₂ is already ppm. An argument *word* carries its own checksum
// (the command does not), which is why writing the VOC state is fourteen bytes on the wire and twelve
// of information.

constexpr std::uint16_t kCmdStartMeasurement = 0x0021;
constexpr std::uint16_t kCmdStopMeasurement = 0x0104;
constexpr std::uint16_t kCmdDataReady = 0x0202;
constexpr std::uint16_t kCmdReadMeasurement = 0x0300;
constexpr std::uint16_t kCmdReadSerial = 0xD033;
constexpr std::uint16_t kCmdActivateHeater = 0x6765;
constexpr std::uint16_t kCmdHeaterMeasurement = 0x6790;
constexpr std::uint16_t kCmdFanCleaning = 0x5607;
constexpr std::uint16_t kCmdVocState = 0x6181;

// The rest of the part's command set, the same sixteen-bit big-endian words: identity and status,
// the raw and number-concentration reads, the VOC/NOx tuning pair, the CO₂ configuration, and the
// temperature-compensation setters. Each command's framing, units and scaling are off the part's
// driver (`sen66_i2c.c`) and recorded in `sen66.md`.
constexpr std::uint16_t kCmdProductName = 0xD014;
constexpr std::uint16_t kCmdProductType = 0xD002;
constexpr std::uint16_t kCmdVersion = 0xD100;
constexpr std::uint16_t kCmdDeviceStatus = 0xD206;
constexpr std::uint16_t kCmdReadAndClearDeviceStatus = 0xD210;
constexpr std::uint16_t kCmdDeviceReset = 0xD304;
constexpr std::uint16_t kCmdReadRawValues = 0x0405;
constexpr std::uint16_t kCmdReadNumberConcentrations = 0x0316;
constexpr std::uint16_t kCmdVocTuning = 0x60D0;
constexpr std::uint16_t kCmdNoxTuning = 0x60E1;
constexpr std::uint16_t kCmdAutoSelfCalibration = 0x6711;
constexpr std::uint16_t kCmdAmbientPressure = 0x6720;
constexpr std::uint16_t kCmdSensorAltitude = 0x6736;
constexpr std::uint16_t kCmdForcedCo2Recalibration = 0x6707;
constexpr std::uint16_t kCmdCo2FactoryReset = 0x6754;
constexpr std::uint16_t kCmdTemperatureOffset = 0x60B2;
constexpr std::uint16_t kCmdTemperatureAcceleration = 0x6100;

/// The settling intervals the part's own driver waits out, in milliseconds: the loop's two, the
/// gap between a command and the reply that answers it, and the two long resets.
constexpr std::uint32_t kStartDelayMs = 50;
constexpr std::uint32_t kStopDelayMs = 1400;
constexpr std::uint32_t kReplyGapMs = 20;
constexpr std::uint32_t kDeviceResetDelayMs = 1200;
constexpr std::uint32_t kCo2FactoryResetDelayMs = 1400;
constexpr std::uint32_t kForcedRecalibrationWaitMs = 500;

/// The data-ready word's second byte when a sample is waiting; anything else means nothing to read.
constexpr std::uint8_t kDataReadyFlag = 0x01;

/// `0x7FFF` in a signed word, and `0xFFFF` in an unsigned one: the value is not available — the
/// heater has not finished, the algorithm has not learned yet, or the channel has no reading. A frame
/// carrying one is still a good frame; the *value* is what is missing, so it is reported as a failed
/// read rather than decoded into a number.
constexpr std::int16_t kUnknownInt16 = 0x7FFF;
constexpr std::uint16_t kUnknownUint16 = 0xFFFF;

/// Reply sizes on the wire, in bytes — one word for the flag, nine for a sample, sixteen for the
/// serial number and the two product strings, two for the SHT pair, four for the VOC state, five for
/// the raw values and the number concentrations, six for a tuning set, two for the device status.
constexpr std::size_t kDataReadyReplyBytes = 3;
constexpr std::size_t kMeasurementReplyBytes = 27;
constexpr std::size_t kSerialReplyBytes = 48;
constexpr std::size_t kHeaterReplyBytes = 2 * 3;
constexpr std::size_t kVocStateReplyBytes = (Sen66::VocState::kBytes / 2) * 3;
constexpr std::size_t kProductStringReplyBytes = 16 * 3;
constexpr std::size_t kVersionReplyBytes = 1 * 3;
constexpr std::size_t kDeviceStatusReplyBytes = 2 * 3;
constexpr std::size_t kRawValuesReplyBytes = 5 * 3;
constexpr std::size_t kNumberConcentrationReplyBytes = 5 * 3;
constexpr std::size_t kTuningReplyBytes = 6 * 3;
constexpr std::size_t kSingleWordReplyBytes = 1 * 3;

/// The largest argument this driver writes: a command word, then up to six words each carrying its
/// own checksum — the six-word algorithm-tuning setters are the widest.
constexpr std::size_t kMaxArgumentWords = 6;
constexpr std::size_t kMaxOutBytes = 2 + kMaxArgumentWords * 3;

/// The scale factors the part reports in: tenths, hundredths, two-hundredths, and none at all.
constexpr float kMassAndIndexScale = 10.0f;
constexpr float kHumidityScale = 100.0f;
constexpr float kTemperatureScale = 200.0f;

static_assert(kSerialReplyBytes == 16 * 3, "a serial number is sixteen checksummed words");
static_assert(kMeasurementReplyBytes == 9 * 3, "a sample is nine checksummed words");
static_assert(kProductStringReplyBytes == kSerialReplyBytes, "both identity strings are sixteen words");
static_assert(kTuningReplyBytes == 6 * 3, "a tuning set is six checksummed words");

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

/// The checksum itself: CRC-8 as the device computes it, over any run of bytes. Used both to verify a
/// reply and to build an argument word.
std::uint8_t crc8(const std::uint8_t* data, std::size_t len) {
    std::uint8_t crc = kCrcSeed;
    for (std::size_t i = 0; i < len; ++i) {
        crc ^= data[i];
        for (int bit = 0; bit < 8; ++bit) {
            crc = (crc & 0x80) ? static_cast<std::uint8_t>((crc << 1) ^ kCrcPolynomial)
                               : static_cast<std::uint8_t>(crc << 1);
        }
    }
    return crc;
}

bool crc_matches(const std::uint8_t* data, std::size_t len, std::uint8_t checksum) {
    return crc8(data, len) == checksum;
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

/// Send a sixteen-bit command that answers nothing, then wait the part's reply gap — the form the
/// heater, the fan cleaning and every other bare command take. The gap is waited even though no reply
/// follows, because the *next* command is what the part is being given room for.
///
/// Returns false when the bus refused the write.
bool command_write(BusHandle device, std::uint16_t command) {
    const std::uint8_t out[2] = {high_byte(command), low_byte(command)};
    if (!bus_write(device, out, sizeof(out))) {
        return false;
    }
    bus_delay_ms(kReplyGapMs);
    return true;
}

/// Send a sixteen-bit command followed by `len` data bytes — **each two-byte word carrying its own
/// checksum**, which is the form an argument takes on this device. The command word itself is bare.
///
/// Returns false when the bus refused the write, or when `len` is not a whole number of words (a
/// caller's mistake, and one the device would reject word by word).
bool command_write_words(BusHandle device, std::uint16_t command, const std::uint8_t* data,
                         std::size_t len) {
    if (len % 2 != 0 || 2 + (len / 2) * 3 > kMaxOutBytes) {
        return false;
    }
    std::uint8_t out[kMaxOutBytes] = {};
    out[0] = high_byte(command);
    out[1] = low_byte(command);
    std::size_t offset = 2;
    for (std::size_t i = 0; i + 2 <= len; i += 2) {
        out[offset] = data[i];
        out[offset + 1] = data[i + 1];
        out[offset + 2] = crc8(&out[offset], 2);
        offset += 3;
    }
    return bus_write(device, out, offset);
}

/// Serialize a command word followed by `count` whole sixteen-bit words — each word big-endian and
/// carrying its own checksum, the command word bare — and write them. No reply follows and no gap is
/// waited here; a caller that needs the part's gap adds it. Returns false when the bus refused the
/// write, or when `count` would overrun the largest frame this driver builds.
bool write_word_list(BusHandle device, std::uint16_t command, const std::uint16_t* words,
                     std::size_t count) {
    if (2 + count * 3 > kMaxOutBytes) {
        return false;
    }
    std::uint8_t out[kMaxOutBytes] = {};
    out[0] = high_byte(command);
    out[1] = low_byte(command);
    std::size_t offset = 2;
    for (std::size_t i = 0; i < count; ++i) {
        out[offset] = high_byte(words[i]);
        out[offset + 1] = low_byte(words[i]);
        out[offset + 2] = crc8(&out[offset], 2);
        offset += 3;
    }
    return bus_write(device, out, offset);
}

/// The same word-list write, then the part's reply gap — the form every setter takes: the part needs
/// room before the next command even though the command itself answers nothing.
bool command_write_word_list(BusHandle device, std::uint16_t command, const std::uint16_t* words,
                             std::size_t count) {
    if (!write_word_list(device, command, words, count)) {
        return false;
    }
    bus_delay_ms(kReplyGapMs);
    return true;
}

/// Copy the data bytes out of a checksummed reply, dropping each word's checksum — the compaction the
/// part's own read does. Used for the two 32-byte identity strings.
void compact_to_string(const std::uint8_t* reply, std::size_t bytes, char* out) {
    for (std::size_t i = 0; i < bytes; ++i) {
        out[i] = static_cast<char>(reply[(i / 2) * 3 + (i % 2)]);
    }
}

/// Decode the 32-bit device-status word from its two checksummed reply words, big-endian (the high
/// word first) into the named flags — the bit layout of `sen66_device_status`.
Sen66::DeviceStatus decode_device_status(const std::uint8_t* reply) {
    const std::uint32_t value =
        (static_cast<std::uint32_t>(word_at(reply, 0)) << 16) | word_at(reply, 1);
    Sen66::DeviceStatus status;
    status.fan_error = ((value >> 4) & 1U) != 0;
    status.rht_error = ((value >> 6) & 1U) != 0;
    status.gas_error = ((value >> 7) & 1U) != 0;
    status.co2_2_error = ((value >> 9) & 1U) != 0;
    status.hcho_error = ((value >> 10) & 1U) != 0;
    status.pm_error = ((value >> 11) & 1U) != 0;
    status.co2_1_error = ((value >> 12) & 1U) != 0;
    status.fan_speed_warning = ((value >> 21) & 1U) != 0;
    return status;
}

/// Read the two-word status frame with `command` and decode it — `0xD206` and `0xD210` differ only in
/// whether the part clears the flags afterwards, not in the frame.
bool read_status(BusHandle device, std::uint16_t command, Sen66::DeviceStatus& status) {
    std::uint8_t reply[kDeviceStatusReplyBytes] = {};
    if (!command_read(device, command, reply, sizeof(reply))) {
        return false;
    }
    if (!all_words_valid(reply, sizeof(reply))) {
        return false;
    }
    status = decode_device_status(reply);
    return true;
}

/// Read a six-word tuning reply with `command` into the shared six-field struct.
bool read_tuning(BusHandle device, std::uint16_t command, Sen66::TuningParameters& parameters) {
    std::uint8_t reply[kTuningReplyBytes] = {};
    if (!command_read(device, command, reply, sizeof(reply))) {
        return false;
    }
    if (!all_words_valid(reply, sizeof(reply))) {
        return false;
    }
    Sen66::TuningParameters decoded;
    decoded.index_offset = signed_word_at(reply, 0);
    decoded.learning_time_offset_hours = signed_word_at(reply, 1);
    decoded.learning_time_gain_hours = signed_word_at(reply, 2);
    decoded.gating_max_duration_minutes = signed_word_at(reply, 3);
    decoded.std_initial = signed_word_at(reply, 4);
    decoded.gain_factor = signed_word_at(reply, 5);
    parameters = decoded;
    return true;
}

/// Write the six tuning words of `parameters` with `command`, each word checksummed, then the gap.
bool write_tuning(BusHandle device, std::uint16_t command,
                  const Sen66::TuningParameters& parameters) {
    const std::uint16_t words[6] = {
        static_cast<std::uint16_t>(parameters.index_offset),
        static_cast<std::uint16_t>(parameters.learning_time_offset_hours),
        static_cast<std::uint16_t>(parameters.learning_time_gain_hours),
        static_cast<std::uint16_t>(parameters.gating_max_duration_minutes),
        static_cast<std::uint16_t>(parameters.std_initial),
        static_cast<std::uint16_t>(parameters.gain_factor),
    };
    return command_write_word_list(device, command, words, 6);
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

bool Sen66::activate_sht_heater() {
    // The bare command and the part's gap. What follows it is the product's: a one-second heater, then
    // the twenty seconds the part's driver asks for before the ambient temperature is the room's again.
    return command_write(device_, kCmdActivateHeater);
}

bool Sen66::read_heater_measurement(HeaterMeasurement& measurement) {
    // Two checksummed words — the humidity sensor's own pair, taken as the heater switched off. Until the
    // heating is complete the device answers `0x7FFF` for both, which is "not available yet" and not a
    // reading: 32767 / 200 would be a temperature no room has.
    std::uint8_t reply[kHeaterReplyBytes] = {};
    if (!command_read(device_, kCmdHeaterMeasurement, reply, sizeof(reply))) {
        return false;
    }
    if (!all_words_valid(reply, sizeof(reply))) {
        return false;
    }
    const std::int16_t humidity = signed_word_at(reply, 0);
    const std::int16_t temperature = signed_word_at(reply, 1);
    if (humidity == kUnknownInt16 || temperature == kUnknownInt16) {
        return false;  // the part has no pair to give yet
    }
    HeaterMeasurement decoded;
    decoded.humidity = static_cast<float>(humidity) / kHumidityScale;
    decoded.temperature = static_cast<float>(temperature) / kTemperatureScale;
    measurement = decoded;
    return true;
}

bool Sen66::start_fan_cleaning() {
    // Ten seconds of full speed, then the part stops the fan itself. Idle only, and the ten seconds after
    // it are the caller's — see the header.
    return command_write(device_, kCmdFanCleaning);
}

bool Sen66::read_voc_state(VocState& state) {
    // Four checksummed words: eight bytes of the algorithm's own state. Decoded into a local and handed
    // over only once the whole frame is good, so a bad exchange never leaves a caller storing a state
    // that was never read.
    std::uint8_t reply[kVocStateReplyBytes] = {};
    if (!command_read(device_, kCmdVocState, reply, sizeof(reply))) {
        return false;
    }
    if (!all_words_valid(reply, sizeof(reply))) {
        return false;
    }
    VocState decoded;
    for (std::size_t i = 0; i < VocState::kBytes; ++i) {
        decoded.bytes[i] = reply[(i / 2) * 3 + (i % 2)];
    }
    state = decoded;
    return true;
}

bool Sen66::write_voc_state(const VocState& state) {
    // The same command word, with the eight bytes as its argument — each word carrying its own checksum.
    return command_write_words(device_, kCmdVocState, state.bytes.data(), state.bytes.size());
}

bool Sen66::read_product_name(std::array<char, 32>& name) {
    // Sixteen checksummed words: a 32-byte, null-padded ASCII string.
    std::uint8_t reply[kProductStringReplyBytes] = {};
    if (!command_read(device_, kCmdProductName, reply, sizeof(reply))) {
        return false;
    }
    if (!all_words_valid(reply, sizeof(reply))) {
        return false;
    }
    std::array<char, 32> decoded{};
    compact_to_string(reply, decoded.size(), decoded.data());
    name = decoded;
    return true;
}

bool Sen66::read_product_type(std::array<char, 32>& type) {
    std::uint8_t reply[kProductStringReplyBytes] = {};
    if (!command_read(device_, kCmdProductType, reply, sizeof(reply))) {
        return false;
    }
    if (!all_words_valid(reply, sizeof(reply))) {
        return false;
    }
    std::array<char, 32> decoded{};
    compact_to_string(reply, decoded.size(), decoded.data());
    type = decoded;
    return true;
}

bool Sen66::read_version(Version& version) {
    // One checksummed word: the firmware major in the high byte, the minor in the low.
    std::uint8_t reply[kVersionReplyBytes] = {};
    if (!command_read(device_, kCmdVersion, reply, sizeof(reply))) {
        return false;
    }
    if (!all_words_valid(reply, sizeof(reply))) {
        return false;
    }
    Version decoded;
    decoded.major = reply[0];
    decoded.minor = reply[1];
    version = decoded;
    return true;
}

bool Sen66::read_device_status(DeviceStatus& status) {
    return read_status(device_, kCmdDeviceStatus, status);
}

bool Sen66::read_and_clear_device_status(DeviceStatus& status) {
    return read_status(device_, kCmdReadAndClearDeviceStatus, status);
}

bool Sen66::reset() {
    // The bare command, then the part's own 1200 ms restart — the same shape as start/stop, with a
    // longer wait and no follow-up exchange.
    const std::uint8_t out[2] = {high_byte(kCmdDeviceReset), low_byte(kCmdDeviceReset)};
    if (!bus_write(device_, out, sizeof(out))) {
        return false;
    }
    bus_delay_ms(kDeviceResetDelayMs);
    return true;
}

bool Sen66::read_raw_values(RawValues& values) {
    // Five checksummed words: the un-interpolated climate pair, then the raw VOC, NOx and CO₂ ticks.
    std::uint8_t reply[kRawValuesReplyBytes] = {};
    if (!command_read(device_, kCmdReadRawValues, reply, sizeof(reply))) {
        return false;
    }
    if (!all_words_valid(reply, sizeof(reply))) {
        return false;
    }
    const std::int16_t humidity = signed_word_at(reply, 0);
    const std::int16_t temperature = signed_word_at(reply, 1);
    const std::uint16_t voc = word_at(reply, 2);
    const std::uint16_t nox = word_at(reply, 3);
    const std::uint16_t co2 = word_at(reply, 4);
    if (humidity == kUnknownInt16 || temperature == kUnknownInt16 || voc == kUnknownUint16 ||
        nox == kUnknownUint16 || co2 == kUnknownUint16) {
        return false;  // a raw channel the part cannot give yet is not a number
    }
    RawValues decoded;
    decoded.humidity = static_cast<float>(humidity) / kHumidityScale;
    decoded.temperature = static_cast<float>(temperature) / kTemperatureScale;
    decoded.voc_ticks = voc;
    decoded.nox_ticks = nox;
    decoded.co2_ppm = co2;
    values = decoded;
    return true;
}

bool Sen66::read_number_concentrations(NumberConcentrations& values) {
    // Five checksummed unsigned words, each scaled ÷10: the size channels in particles/cm³.
    std::uint8_t reply[kNumberConcentrationReplyBytes] = {};
    if (!command_read(device_, kCmdReadNumberConcentrations, reply, sizeof(reply))) {
        return false;
    }
    if (!all_words_valid(reply, sizeof(reply))) {
        return false;
    }
    if (word_at(reply, 0) == kUnknownUint16 || word_at(reply, 1) == kUnknownUint16 ||
        word_at(reply, 2) == kUnknownUint16 || word_at(reply, 3) == kUnknownUint16 ||
        word_at(reply, 4) == kUnknownUint16) {
        return false;  // a channel the part cannot give yet is not 6553 particles/cm³
    }
    NumberConcentrations decoded;
    decoded.pm0_5 = static_cast<float>(word_at(reply, 0)) / kMassAndIndexScale;
    decoded.pm1_0 = static_cast<float>(word_at(reply, 1)) / kMassAndIndexScale;
    decoded.pm2_5 = static_cast<float>(word_at(reply, 2)) / kMassAndIndexScale;
    decoded.pm4_0 = static_cast<float>(word_at(reply, 3)) / kMassAndIndexScale;
    decoded.pm10_0 = static_cast<float>(word_at(reply, 4)) / kMassAndIndexScale;
    values = decoded;
    return true;
}

bool Sen66::read_voc_tuning(TuningParameters& parameters) {
    return read_tuning(device_, kCmdVocTuning, parameters);
}

bool Sen66::write_voc_tuning(const TuningParameters& parameters) {
    return write_tuning(device_, kCmdVocTuning, parameters);
}

bool Sen66::read_nox_tuning(TuningParameters& parameters) {
    return read_tuning(device_, kCmdNoxTuning, parameters);
}

bool Sen66::write_nox_tuning(const TuningParameters& parameters) {
    return write_tuning(device_, kCmdNoxTuning, parameters);
}

bool Sen66::read_automatic_self_calibration(bool& enabled) {
    // One checksummed word: a padding high byte (0x00), the status in the low byte — 0x01 enabled,
    // 0x00 disabled.
    std::uint8_t reply[kSingleWordReplyBytes] = {};
    if (!command_read(device_, kCmdAutoSelfCalibration, reply, sizeof(reply))) {
        return false;
    }
    if (!all_words_valid(reply, sizeof(reply))) {
        return false;
    }
    enabled = reply[1] == 0x01;
    return true;
}

bool Sen66::write_automatic_self_calibration(bool enabled) {
    // One argument word: the high byte is padding (0x00), the low byte the status (0x0001 / 0x0000).
    const std::uint16_t word = enabled ? 1U : 0U;
    return command_write_word_list(device_, kCmdAutoSelfCalibration, &word, 1);
}

bool Sen66::read_ambient_pressure(std::uint16_t& pressure_hpa) {
    std::uint8_t reply[kSingleWordReplyBytes] = {};
    if (!command_read(device_, kCmdAmbientPressure, reply, sizeof(reply))) {
        return false;
    }
    if (!all_words_valid(reply, sizeof(reply))) {
        return false;
    }
    pressure_hpa = word_at(reply, 0);
    return true;
}

bool Sen66::write_ambient_pressure(std::uint16_t pressure_hpa) {
    return command_write_word_list(device_, kCmdAmbientPressure, &pressure_hpa, 1);
}

bool Sen66::read_sensor_altitude(std::uint16_t& altitude_m) {
    std::uint8_t reply[kSingleWordReplyBytes] = {};
    if (!command_read(device_, kCmdSensorAltitude, reply, sizeof(reply))) {
        return false;
    }
    if (!all_words_valid(reply, sizeof(reply))) {
        return false;
    }
    altitude_m = word_at(reply, 0);
    return true;
}

bool Sen66::write_sensor_altitude(std::uint16_t altitude_m) {
    return command_write_word_list(device_, kCmdSensorAltitude, &altitude_m, 1);
}

bool Sen66::force_co2_recalibration(std::uint16_t target_ppm, std::uint16_t& correction) {
    // The command and one argument word (the target concentration), then the part's ~500 ms to run the
    // recalibration, then one checksummed feedback word. No 20 ms reply gap: the 500 ms *is* the wait
    // before the feedback, exactly as the part's driver has it.
    if (!write_word_list(device_, kCmdForcedCo2Recalibration, &target_ppm, 1)) {
        return false;
    }
    bus_delay_ms(kForcedRecalibrationWaitMs);
    std::uint8_t reply[kSingleWordReplyBytes] = {};
    if (!bus_read(device_, reply, sizeof(reply))) {
        return false;
    }
    if (!all_words_valid(reply, sizeof(reply))) {
        return false;
    }
    const std::uint16_t value = word_at(reply, 0);
    if (value == kUnknownUint16) {
        return false;  // 0xFFFF is the part's report of a failed recalibration
    }
    correction = value;
    return true;
}

bool Sen66::co2_factory_reset() {
    // The bare command, then the part's own 1400 ms — the same shape as reset(), a different wait.
    const std::uint8_t out[2] = {high_byte(kCmdCo2FactoryReset), low_byte(kCmdCo2FactoryReset)};
    if (!bus_write(device_, out, sizeof(out))) {
        return false;
    }
    bus_delay_ms(kCo2FactoryResetDelayMs);
    return true;
}

bool Sen66::write_temperature_offset(std::int16_t offset, std::int16_t slope,
                                     std::uint16_t time_constant, std::uint16_t slot) {
    // Four argument words: offset (÷200 °C), slope (÷10000), time constant (s), slot (0..4).
    const std::uint16_t words[4] = {
        static_cast<std::uint16_t>(offset),
        static_cast<std::uint16_t>(slope),
        time_constant,
        slot,
    };
    return command_write_word_list(device_, kCmdTemperatureOffset, words, 4);
}

bool Sen66::write_temperature_acceleration(std::uint16_t k, std::uint16_t p, std::uint16_t t1,
                                            std::uint16_t t2) {
    // Four argument words, each ÷10: filter constants K and P, and the two time constants T1 and T2.
    const std::uint16_t words[4] = {k, p, t1, t2};
    return command_write_word_list(device_, kCmdTemperatureAcceleration, words, 4);
}

}  // namespace sen66
