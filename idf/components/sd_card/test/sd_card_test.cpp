// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

// sd_card's **host test** — the session logic exercised on this machine, with no board, no chip and no
// card.
//
// `sd_card_bus.hpp` resolves to the fake in this directory, because the seam is included with angle
// brackets and this directory is ahead of the component's `include/` on the include path. So a session
// goes in as *bytes* and what reached the card comes back out of a map.
//
// The cases, and why each is worth a test rather than a comment:
//
//   * a session is **one file**, and it is created by opening it — the invariant a reader depends on;
//   * a record is **exactly** the size it was opened with, so a file can be read by record index;
//   * the count is the file's size **divided**, so half a record is not counted — the power-cut case;
//   * `seal()` renames, and the next session takes the next name, so two sessions never share a file;
//   * `recover()` seals an orphan, and `open_session()` does it first — the boot after a power loss;
//   * a card that stops taking writes **fails the append** rather than silently counting it;
//   * presence and the used fraction are what the card says, and "unknown" is not "empty";
//   * a mount point too long for the buffer loses its tail, not the file's name — the truncation case.

#include <sd_card_bus.hpp>
#include "sd_card.hpp"

#include <cstdio>
#include <cstring>
#include <string>
#include <vector>

namespace {

int failures = 0;

void expect(bool ok, const char* what) {
    if (!ok) {
        std::printf("FAIL %s\n", what);
        ++failures;
    }
}

/// The record the cases write: deliberately not `messages::Sample`, because this driver has no message —
/// what it is given is bytes, and a test that used a real message would be testing the caller's layout.
struct Record {
    std::uint32_t sequence;
    std::int32_t value;
};

constexpr const char* kMount = "/card";
constexpr const char* kOpen = "/card/session.open";

/// The `index`th `Record` of `path`, so a case can assert the bytes arrived as they were given.
Record record_at(const std::string& path, std::size_t index) {
    Record record{};
    const sd_card::FakeFile bytes = sd_card::fake_bytes(path);
    if ((index + 1) * sizeof(Record) <= bytes.size()) {
        std::memcpy(&record, bytes.data() + index * sizeof(Record), sizeof(Record));
    }
    return record;
}

void append_records(sd_card::SdCard& card, unsigned count) {
    for (unsigned i = 0; i < count; ++i) {
        const Record record{i, static_cast<std::int32_t>(i) * 10};
        const auto* bytes = reinterpret_cast<const std::uint8_t*>(&record);
        expect(card.append(bytes), "a record is accepted by an open session");
    }
}

// --- 1. a card that is not there is refused, and says so -------------------------------------------

void an_absent_card_is_refused() {
    sd_card::fake_reset();
    sd_card::fake_card_present() = false;

    sd_card::SdCard card{kMount};
    expect(!card.mount(), "a card that does not answer is not mounted");
    expect(!card.present(), "and it does not report itself present");
    expect(!card.open_session(sizeof(Record)), "so a session is refused");
    expect(!card.session_open(), "and no session is open");
    expect(sd_card::fake_files().empty(), "and nothing was created on the card");
}
// --- 2. a session is one file, and a record is its own size ----------------------------------------

void a_session_is_one_file_of_fixed_records() {
    sd_card::fake_reset();

    sd_card::SdCard card{kMount};
    expect(card.mount(), "a card that answers is mounted");
    expect(card.present(), "and reports itself present");
    expect(!card.session_open(), "no session is open before one is asked for");

    expect(card.open_session(sizeof(Record)), "a session opens");
    expect(card.session_open(), "and says so");
    expect(sd_card::exists(kOpen), "and the file exists from the moment it is opened");
    expect(!sd_card::exists("/card/session-0.rec"), "and it is not sealed yet");

    append_records(card, 3);

    expect(sd_card::fake_bytes(kOpen).size() == 3 * sizeof(Record),
           "three records are exactly three record sizes on the card");
    expect(card.sample_count() == 3, "and the count is derived from the file's size");

    const Record first = record_at(kOpen, 0);
    const Record third = record_at(kOpen, 2);
    expect(first.sequence == 0 && first.value == 0, "the bytes arrived as they were given");
    expect(third.sequence == 2 && third.value == 20, "and in the order they were written");

    expect(!card.open_session(sizeof(Record)), "a second session is refused while one is open");
}

// --- 3. the count divides, so half a record is not a record ---------------------------------------

void a_partial_record_is_not_counted() {
    sd_card::fake_reset();

    sd_card::SdCard card{kMount};
    card.mount();
    card.open_session(sizeof(Record));
    append_records(card, 2);

    // A power cut mid-record: the bytes are there, truncated. Nothing in this driver can remove them, so
    // what it must not do is count them.
    const Record torn{99, 990};
    const auto* bytes = reinterpret_cast<const std::uint8_t*>(&torn);
    expect(sd_card::write(sd_card::open_append(kOpen), bytes, sizeof(Record) - 1),
           "the fake records a torn write");

    expect(card.sample_count() == 2, "two whole records are two, whatever trails them");
}

// --- 4. seal renames, and the next session takes the next name -------------------------------------

void sealing_names_the_file() {
    sd_card::fake_reset();

    sd_card::SdCard card{kMount};
    card.mount();
    card.open_session(sizeof(Record));
    append_records(card, 2);

    card.seal();
    expect(!card.session_open(), "sealing closes the session");
    expect(!sd_card::exists(kOpen), "the open name is gone");
    expect(sd_card::exists("/card/session-0.rec"), "and the file has its final name");
    expect(sd_card::fake_bytes("/card/session-0.rec").size() == 2 * sizeof(Record),
           "with its records intact");
    expect(card.sample_count() == 2, "and the sealed session still reports what it held");

    // A second session must not land on the first one's name.
    card.open_session(sizeof(Record));
    append_records(card, 1);
    card.seal();
    expect(sd_card::exists("/card/session-1.rec"), "the second session takes the next name");
    expect(sd_card::fake_bytes("/card/session-1.rec").size() == sizeof(Record),
           "and holds only its own record");

    // Sealing nothing is not a failure — a caller may stop a session it never started.
    card.seal();
}

// --- 5. a session a power loss left open is sealed, not appended to --------------------------------

void an_orphan_is_sealed_on_the_next_start() {
    sd_card::fake_reset();

    // A boot that died with a session open: the file is still under its open name.
    const Record record{7, 70};
    const auto* bytes = reinterpret_cast<const std::uint8_t*>(&record);
    expect(sd_card::write(sd_card::open_append(kOpen), bytes, sizeof(Record)), "the orphan exists");

    sd_card::SdCard card{kMount};
    card.mount();
    card.recover();
    expect(!sd_card::exists(kOpen), "recovery takes the orphan off its open name");
    expect(sd_card::exists("/card/session-0.rec"), "and gives it a sealed one");
    expect(sd_card::fake_bytes("/card/session-0.rec").size() == sizeof(Record),
           "with what it had already written");

    card.recover();
    expect(sd_card::exists("/card/session-0.rec"), "recovering twice is a no-op");

    // And a session opened without an explicit `recover()` still cannot append to an orphan: the opening
    // path seals it first, which is what keeps two recordings out of one file.
    expect(sd_card::write(sd_card::open_append(kOpen), bytes, sizeof(Record)),
           "a second orphan exists");
    expect(card.open_session(sizeof(Record)), "a session opens over it");
    expect(sd_card::exists("/card/session-1.rec"), "the orphan was sealed on the way in");
    expect(sd_card::fake_bytes(kOpen).empty(), "and the new session starts empty");
}

// --- 6. a card that stops taking writes fails the append ------------------------------------------

void a_write_failure_is_not_counted() {
    sd_card::fake_reset();

    sd_card::SdCard card{kMount};
    card.mount();
    card.open_session(sizeof(Record));
    append_records(card, 1);

    sd_card::fake_writable() = false;
    const Record record{1, 10};
    const auto* bytes = reinterpret_cast<const std::uint8_t*>(&record);
    expect(!card.append(bytes), "an append onto a card that has stopped taking writes fails");
    expect(card.sample_count() == 1, "and does not count the record it did not write");

    sd_card::fake_writable() = true;
    expect(card.append(bytes), "and a later append succeeds once the card answers again");

    // Nothing to append, and nowhere to append it: both refusals, neither a crash.
    expect(!card.append(nullptr), "a null record is refused");
    card.seal();
    expect(!card.append(bytes), "and a record after the session is sealed is refused");
}

// --- 7. the used fraction is the card's, and unknown is not empty ---------------------------------

void the_used_fraction_is_the_cards() {
    sd_card::fake_reset();
    sd_card::fake_used_percent() = 87;

    sd_card::SdCard card{kMount};
    card.mount();
    expect(card.percent_used() == 87, "a mounted card reports its own used fraction");

    // A card that is gone has no fraction to report — and `0` says "unknown" rather than "empty", which is
    // what the caller's `present()` check is for.
    sd_card::fake_card_present() = false;
    expect(!card.present(), "the card has gone");
    expect(card.percent_used() == 0, "and an absent card reports no fraction rather than a stored one");

    sd_card::fake_reset();
    sd_card::SdCard fresh{kMount};
    expect(!fresh.open_session(0), "a record size of zero is refused");
    expect(fresh.open_session(sizeof(Record)), "and a real one is not");

    // A mount point with a trailing slash is the same volume, not a doubled path.
    sd_card::fake_reset();
    sd_card::SdCard slashed{"/card/"};
    slashed.mount();
    expect(slashed.open_session(sizeof(Record)), "a trailing slash on the mount point is trimmed");
    expect(sd_card::exists("/card/session.open"), "so the path is joined once, not twice");
}

// --- 8. a mount point too long loses its tail, never the name -------------------------------------

/// A mount point longer than [`SdCard::kMaxMountPoint`] is trimmed **before** the name is joined, so the
/// path that is opened is always one the driver can name in full.
///
/// The compiler cannot be the only guard here: `-Wformat-truncation` proves the join fits the buffer, and
/// says nothing about the join *cutting the name*. The two sizes exist for exactly that reason, and this
/// asserts the relationship rather than the numbers — whatever the mount point, the file opened is one
/// whose last component is `session.open`.
void a_long_mount_point_keeps_the_name() {
    sd_card::fake_reset();
    const std::string long_mount(120, 'm');

    sd_card::SdCard card{long_mount.c_str()};
    expect(card.open_session(sizeof(Record)), "a mount point longer than the buffer still opens a session");

    const auto& files = sd_card::fake_files();
    expect(files.size() == 1, "and still names exactly one session file");

    const std::string path = files.empty() ? std::string{} : files.begin()->first;
    constexpr const char* kSuffix = "/session.open";
    const std::size_t suffix = std::strlen(kSuffix);
    expect(path.size() <= sd_card::SdCard::kMaxPath - 1, "the path fits the buffer it is built in");
    expect(path.size() >= suffix && path.compare(path.size() - suffix, suffix, kSuffix) == 0,
           "and the name survives — a truncated path would open a different file");
}

}  // namespace

int main() {
    an_absent_card_is_refused();
    a_session_is_one_file_of_fixed_records();
    a_partial_record_is_not_counted();
    sealing_names_the_file();
    an_orphan_is_sealed_on_the_next_start();
    a_write_failure_is_not_counted();
    the_used_fraction_is_the_cards();
    a_long_mount_point_keeps_the_name();

    if (failures != 0) {
        std::printf("%d case(s) failed\n", failures);
        return 1;
    }
    std::printf("ok\n");
    return 0;
}
