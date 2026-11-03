// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

#pragma once

// A characteristic's value: the serialized bytes of one message.
//
// The framework moves bytes; it does not parse them. The typed half - building a FlatBuffers
// message into a Value and reading one back - is `ble_flatbuffers.hpp`, kept apart so this file
// needs no FlatBuffers header and the model stays testable on a host without it.

#include <cstddef>
#include <cstdint>
#include <span>
#include <utility>
#include <vector>

namespace ble {

class Value {
public:
    Value() = default;
    explicit Value(std::vector<std::uint8_t> bytes) : bytes_(std::move(bytes)) {}

    bool empty() const { return bytes_.empty(); }
    std::size_t size() const { return bytes_.size(); }
    const std::uint8_t* data() const { return bytes_.data(); }
    std::span<const std::uint8_t> bytes() const { return bytes_; }

    void clear() { bytes_.clear(); }

    bool operator==(const Value& other) const { return bytes_ == other.bytes_; }
    bool operator!=(const Value& other) const { return !(*this == other); }

private:
    std::vector<std::uint8_t> bytes_;
};

}  // namespace ble
