// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

#pragma once

// The typed FlatBuffers codec over `Value`: build a message into a Value, and read one back.
//
// Kept apart from `ble_value.hpp` because this file needs the FlatBuffers header, which comes from
// the vendored `flatbuffers` component (../flatbuffers) and is not present on a host test build. The
// model itself never includes this file - an application that wants typed values includes it.

#include "ble_value.hpp"

#include <flatbuffers/flatbuffers.h>

#include <vector>

namespace ble {

/// Build `fn(builder)` - which returns a `flatbuffers::Offset<T>` or a struct offset - and move the
/// finished buffer into `value`. Returns false when the builder refused (out of memory).
template <typename Fn>
bool encode(Fn&& fn, Value& value) {
    flatbuffers::FlatBufferBuilder builder;
    auto root = fn(builder);
    if (root.IsNull()) {
        return false;
    }
    builder.Finish(root);
    value = Value(std::vector<std::uint8_t>(builder.GetBufferPointer(),
                                            builder.GetBufferPointer() + builder.GetSize()));
    return true;
}

/// Read a message back out of a Value. Returns nullptr when the buffer is empty.
///
/// This trusts the buffer - a Value this framework wrote via `encode` is exactly one finished
/// message. A value a **peer** wrote is not trusted; verify it first with the generated
/// `Verify<T>Buffer(verifier)` and then read it with `flatbuffers::GetRoot<T>`.
template <typename T>
const T* decode(const Value& value) {
    if (value.empty()) {
        return nullptr;
    }
    return flatbuffers::GetRoot<T>(value.data());
}

}  // namespace ble
