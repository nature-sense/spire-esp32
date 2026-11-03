// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

#pragma once

// The **fake card** `sd_card`'s host test runs against.
//
// The same functions as the real `sd_card_bus.hpp` — that is the whole contract, and the reason the
// session logic above them is the same code the firmware runs. Behind them:
//
//   * a **card** that is a map of path → bytes, so a file's *size* is a real thing a test can assert on
//     rather than a number the driver remembered;
//   * the two facts a card exposes and a test has to be able to change: whether one is **there** and how
//     **full** it is — the pair a recorder refuses a session on;
//   * a **refusal** switch, because "the card stopped taking writes" is the failure that matters most and
//     the one a happy-path fixture never reproduces.
//
// Globals, because the component's seam is free functions. That is the price of a seam this thin — and it
// is why this file lives under `test/`: it is never linked into firmware.

#include <cstddef>
#include <cstdint>
#include <map>
#include <string>
#include <vector>

namespace sd_card {

/// The same name as the real header's, and deliberately a different thing: here the handle **is the path**.
///
/// Nothing is allocated and nothing is dereferenced — a path is already a stable, unique name for the open
/// file, and using it as the token is what lets `write` find the bytes without a lookup table of its own.
/// A component that reached into the handle would be one this fake could not stand in for.
using FileHandle = const char*;

/// One file's contents, in the order it was written.
using FakeFile = std::vector<std::uint8_t>;

/// Every file on the fake card, keyed by path.
inline std::map<std::string, FakeFile>& fake_files() {
    static std::map<std::string, FakeFile> files;
    return files;
}

/// Whether a card answers a probe and a mount. `true` until a test says otherwise.
inline bool& fake_card_present() {
    static bool present = true;
    return present;
}

/// The used fraction `used_percent` reports.
inline unsigned& fake_used_percent() {
    static unsigned used = 0;
    return used;
}

/// Whether the card still takes writes. `false` is a card pulled out or worn out mid-session.
inline bool& fake_writable() {
    static bool writable = true;
    return writable;
}

/// Forget the last test's files, and point the fake at a card that is present, empty and writable.
inline void fake_reset() {
    fake_files().clear();
    fake_card_present() = true;
    fake_used_percent() = 0;
    fake_writable() = true;
}

/// The bytes of `path` — empty when there is no such file. A convenience so a case can assert what was
/// written without reaching into the map's iterators.
inline FakeFile fake_bytes(const std::string& path) {
    const auto found = fake_files().find(path);
    return found == fake_files().end() ? FakeFile{} : found->second;
}

/// Mounting is a presence probe here: a card that answers can be mounted, and one that does not cannot.
inline bool mount(const char*) { return fake_card_present(); }

inline bool present(const char*) { return fake_card_present(); }

inline unsigned used_percent(const char*) { return fake_used_percent(); }

/// Opening creates the file, so `exists` is true from the moment a session is open — which is what makes
/// `open_session` observable before anything is appended to it.
inline FileHandle open_append(const char* path) {
    if (!fake_card_present() || !fake_writable()) {
        return nullptr;
    }
    fake_files()[path];
    return path;
}

inline bool write(FileHandle file, const std::uint8_t* data, std::size_t len) {
    if (file == nullptr || !fake_writable()) {
        return false;
    }
    FakeFile& bytes = fake_files()[file];
    bytes.insert(bytes.end(), data, data + len);
    return true;
}

/// A flush is a no-op on a medium that cannot lose power, except when the card has stopped taking writes —
/// which is the case a recorder's "flush per record" is there to notice.
inline bool flush(FileHandle file) { return file != nullptr && fake_writable(); }

inline void close(FileHandle) {}

inline long file_size(const char* path) {
    const auto found = fake_files().find(path);
    if (found == fake_files().end()) {
        return -1;
    }
    return static_cast<long>(found->second.size());
}

inline bool exists(const char* path) { return fake_files().count(path) != 0; }

/// A rename that would overwrite is **refused**, as it is on a card: the numbering never has to be
/// recovered from a lost file, so a bug that picked an occupied name shows up as a failed seal.
inline bool rename_file(const char* from, const char* to) {
    const auto source = fake_files().find(from);
    if (source == fake_files().end() || fake_files().count(to) != 0) {
        return false;
    }
    fake_files()[to] = source->second;
    fake_files().erase(source);
    return true;
}

}  // namespace sd_card
