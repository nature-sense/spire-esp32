// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

#pragma once

// sd_card's **seam**: the whole of its interface to the card, and the only place in this component that
// touches the filesystem.
//
// Everything above this file is written in terms of the calls below and nothing else. That is what makes
// a recorder testable on a host: `test/` compiles this component against a *fake* `sd_card_bus.hpp` with
// the same functions, which keeps the files in a map rather than on a card. No board, no chip, no IDF,
// no hardware.
//
// **Why the seam is not a register protocol.** Every other driver in this library frames a command and
// reads a reply; a card does not answer like that. Its interface is a *volume*: the mount makes a tree
// appear, and from then on the protocol is `fopen`/`fwrite`/`fflush`. So the seam is those calls, and
// keeping them here — instead of calling them from `sd_card.cpp` — is the same discipline as keeping
// `bus_write_read` in `sen66_bus.hpp`: what a fake has to stand in for is one small file, not the
// component.
//
// Two of these calls are a **TODO**, and they are the two that need a real mount: `mount` and
// `used_percent`. Both are where an IDF header legitimately belongs, and both are the reason this
// component's `CMakeLists.txt` says `REQUIRES` will gain `fatfs` and `sdmmc` when they are filled in.
// Until then `mount` answers `false` — a driver that has not mounted anything has not found a card, and
// saying so is the honest answer.

#include <cstddef>
#include <cstdint>
#include <cstdio>
#include <sys/stat.h>

namespace sd_card {

/// This component's handle to the **open session file**.
///
/// In firmware it **is** newlib's `FILE*`, which is what the VFS hands back once a volume is mounted; in
/// the host test it is a token that nothing dereferences. The component names `FileHandle` and never
/// `FILE*`, which is what lets one header compile in both places.
using FileHandle = std::FILE*;

/// Mount the volume at `mount_point`. `false` when no card answered.
///
/// TODO: the SDMMC mount — `esp_vfs_fat_sdmmc_mount(mount_point, &host, &slot, &mount_config, &card)` —
/// and then `false` only when the card did not answer. Both symbols arrive with `fatfs` and `sdmmc`,
/// which is what this component's `REQUIRES` gains at the same moment. Mounting is the driver's and not
/// the application's because the *slot* is what a card is: an application that mounted for itself would
/// be one that knew how the card is wired, which is exactly what this component exists to keep out of it.
inline bool mount(const char* mount_point) {
    (void)mount_point;
    return false;
}

/// Whether a card answers at `mount_point` right now.
///
/// A mounted volume is a directory in the VFS, so this is the question "is the mount still there" — and
/// it is asked live rather than remembered, because a card can be pulled out between two messages.
inline bool present(const char* mount_point) {
    struct stat info {};
    return ::stat(mount_point, &info) == 0;
}

/// The card's used fraction, in percent.
///
/// TODO: `esp_vfs_fat_info(mount_point, &total, &free)`, then `(total - free) * 100 / total`. It is the
/// filesystem's own free-space query rather than a byte count this component keeps, because the card is
/// shared with whatever else the application writes and only the filesystem knows the whole truth.
inline unsigned used_percent(const char* mount_point) {
    (void)mount_point;
    return 0;
}

/// Open `path` for appending, creating it when it is not there. `nullptr` when it could not be opened.
///
/// Append rather than truncate: the whole point of the session file is that a write that did not happen
/// leaves the ones before it alone. A power cut therefore costs at most the record being written, which
/// is what makes a `SIGPWR`-free recorder possible at all.
inline FileHandle open_append(const char* path) {
    return std::fopen(path, "ab");
}

/// Append `len` bytes. `false` when fewer than `len` were written.
inline bool write(FileHandle file, const std::uint8_t* data, std::size_t len) {
    return file != nullptr && std::fwrite(data, 1, len, file) == len;
}

/// Push what has been written out of the library's buffer. `false` when the medium refused it.
///
/// This is the call the recorder's "flush per write" rests on, and it is not optional: a record that is
/// still in a `FILE`'s buffer when the power goes is a record that was never written, whatever the count
/// said.
inline bool flush(FileHandle file) {
    return file != nullptr && std::fflush(file) == 0;
}

/// Close the handle. A close flushes, so this is also the last chance a record has to reach the card.
inline void close(FileHandle file) {
    if (file != nullptr) {
        std::fclose(file);
    }
}

/// The size of `path` in bytes, or `-1` when it is not there.
///
/// The count is derived from this rather than counted: a counter kept beside the file is a second truth,
/// and the moment the two disagree the file is right.
inline long file_size(const char* path) {
    struct stat info {};
    if (::stat(path, &info) != 0) {
        return -1;
    }
    return static_cast<long>(info.st_size);
}

/// Whether `path` exists.
inline bool exists(const char* path) {
    struct stat info {};
    return ::stat(path, &info) == 0;
}

/// Rename `from` to `to`; `false` when `from` is missing or the rename was refused.
///
/// A rename is the only way to give a file its final name **atomically**: the name a reader trusts either
/// points at a finished file or does not exist, and never at one that is still being appended to. That is
/// what sealing a session is.
inline bool rename_file(const char* from, const char* to) {
    return std::rename(from, to) == 0;
}

}  // namespace sd_card
