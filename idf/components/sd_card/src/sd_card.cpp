// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

#include "sd_card.hpp"
#include <sd_card_bus.hpp>

#include <cstdio>
#include <cstring>

namespace sd_card {

namespace {

/// The next free `<mount>/session-<n>.rec`, written into `out`.
///
/// Scanned by **existence** rather than kept as a counter: the numbering is then the card's own contents,
/// which survive a reflash and a change of firmware — and a card written by an older image keeps counting
/// from where that image stopped, which a counter reset to zero would not.
///
/// Bounded because a truncated path would otherwise loop for ever: once `n` outgrows `cap`, `snprintf`
/// keeps producing the same string and `exists` keeps answering the same way.
void next_sealed_path(char* out, std::size_t cap, const char* mount_point) {
    for (unsigned n = 0; n < 100000u; ++n) {
        std::snprintf(out, cap, "%s/session-%u.rec", mount_point, n);
        if (!exists(out)) {
            return;
        }
    }
}

}  // namespace

SdCard::SdCard(const char* mount_point) {
    std::snprintf(mount_point_, sizeof(mount_point_), "%s",
                  mount_point == nullptr ? "" : mount_point);
    // A trailing slash on the mount point would double the one every path below joins with, and the
    // resulting `//` is not the same string to `rename` as it is to `stat` on every platform.
    std::size_t length = std::strlen(mount_point_);
    while (length > 0 && mount_point_[length - 1] == '/') {
        mount_point_[--length] = '\0';
    }
    std::snprintf(open_path_, sizeof(open_path_), "%s/session.open", mount_point_);
}

bool SdCard::mount() { return sd_card::mount(mount_point_); }

bool SdCard::present() const { return sd_card::present(mount_point_); }

unsigned SdCard::percent_used() const {
    // An absent card has no free space to report, and `0` is the honest reading of "unknown" — the
    // caller tells the two apart with `present()`, which is the question it should be asking anyway.
    return present() ? used_percent(mount_point_) : 0;
}

bool SdCard::open_session(std::size_t record_size) {
    if (record_size == 0 || session_open() || !present()) {
        return false;
    }
    // Seal a session a power loss left open *before* opening onto the same name: appending to the orphan
    // would put two recordings in one file, and then the count would be a lie about both of them.
    recover();
    file_ = open_append(open_path_);
    if (file_ == nullptr) {
        return false;
    }
    record_size_ = record_size;
    last_count_ = 0;
    return true;
}

bool SdCard::append(const std::uint8_t* record) {
    if (!session_open() || record == nullptr) {
        return false;
    }
    if (!write(file_, record, record_size_)) {
        return false;
    }
    // The flush is the record's arrival, not a tidiness step: until it returns, the bytes are the
    // library's and a power cut erases them without leaving a short file to notice.
    return flush(file_);
}

unsigned SdCard::sample_count() const {
    if (record_size_ == 0) {
        return 0;
    }
    const long bytes = file_size(open_path_);
    if (bytes >= 0) {
        last_count_ = static_cast<unsigned>(static_cast<std::size_t>(bytes) / record_size_);
    }
    return last_count_;
}

void SdCard::seal() {
    if (!session_open()) {
        return;
    }
    // Derive the count while the file is still under its open name. Once it is renamed there is nothing
    // left to measure, and this is the number the session is reported to have held.
    sample_count();
    // Flush, then close, then rename — in that order, and the order is the point. The rename is what
    // publishes the file, so it must not happen while the file is still being written: a reader that
    // opened a sealed name would otherwise be reading a recording that is still going.
    flush(file_);
    close(file_);
    file_ = nullptr;

    char sealed[kMaxPath] = {};
    next_sealed_path(sealed, sizeof(sealed), mount_point_);
    rename_file(open_path_, sealed);
}

void SdCard::recover() {
    if (session_open() || !exists(open_path_)) {
        return;
    }
    char sealed[kMaxPath] = {};
    next_sealed_path(sealed, sizeof(sealed), mount_point_);
    rename_file(open_path_, sealed);
}

}  // namespace sd_card
