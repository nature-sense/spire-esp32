// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

#pragma once

#include <sd_card_bus.hpp>

#include <cstddef>
#include <cstdint>

namespace sd_card {

/// An **SD card**: the medium a recording session is written to.
///
/// It is the driver behind a recorder, and it is shaped by the one thing a card does that a sensor does
/// not — it *keeps* what it is given, and it can lose it. So the class answers three questions a recorder
/// has to ask and cannot answer itself:
///
///  * **is there a card** (`mount`, `present`) — and how full is it (`percent_used`), which is the
///    difference between refusing a session and opening one that dies on its first record;
///  * **write this record, no matter what happens next** (`open_session`, `append`) — append-only, one
///    flush per record, and a fixed record size, so a half-written record is a short file rather than a
///    corrupt one;
///  * **is this file finished** (`seal`, `sample_count`) — a session is *one file*, named by a rename, so
///    a reader never opens a file that is still being appended to.
///
/// **A session is one file, and its name is the whole of its state.** The open session lives at
/// `<mount>/session.open`; sealing renames it to `<mount>/session-<n>.rec`, the next `n` being the first
/// one the card does not already have. That is deliberately the card's own contents rather than a counter
/// kept anywhere else: a reflash, a swap between two firmware images, or a card that spent a season in a
/// drawer all leave the numbering correct, because the numbering *is* what is on the card.
///
/// **A session a power loss left open is sealed, not appended to.** `recover()` renames the orphan, and
/// `open_session()` calls it first, so two sessions never share one file and the count never mixes them.
///
/// What is fixed here, and worth keeping:
///
///  * it takes its **mount point**, not its pins — how the card is wired is the board's, and a driver that
///    knew a slot could be adopted by exactly one board. The mount point is a handle in the same sense a
///    bus handle is: the application mounted, or this driver did on its behalf, and what is handed in is
///    where it appeared;
///  * it names **no actor, no task and no framework type** — what drives it is the product's business;
///  * it reaches the medium through the seam in `sd_card_bus.hpp` and nothing else, so it is testable on a
///    host (`test/`) as well as on the chip;
///  * it reports failure by **returning false**, never by logging, so the caller can tell "no card" from
///    "the card is full" from "this write failed" — three problems with three different answers;
///  * the **record size is the caller's**, given once at `open_session` and never in `append`: a driver
///    that guessed a layout would be one whose file a reader could not be written against.
class SdCard {
public:
    /// The longest path this component builds — a mount point, a slash and a name.
    ///
    /// Fixed rather than heap-allocated because a driver that allocates is a driver whose failure mode is
    /// an `abort()` on a board with no operator watching. A mount point longer than this is truncated,
    /// which is visible in the path it then fails to find rather than in a crash.
    static constexpr std::size_t kMaxPath = 128;

    /// The longest mount point this component keeps — `kMaxPath` less the room the longest name a path
    /// below joins onto it needs (`/session-99999.rec`).
    ///
    /// Two sizes rather than one because the join is a `snprintf` into a fixed buffer: a mount point
    /// allowed to fill the whole path leaves the compiler unable to prove the result fits, and
    /// `-Wformat-truncation` is right to refuse that. Relating the sizes here, in the type, makes the
    /// proof hold for every mount point rather than for the ones a test happened to try — and a
    /// truncated open path is not a failed open, it is a *different file*.
    static constexpr std::size_t kMaxMountPoint = kMaxPath - 32;

    /// `mount_point` is the path the card's volume appears at (e.g. `"/sdcard"`), not an address: the slot
    /// and the pins are the application's, and this is what it hands over.
    explicit SdCard(const char* mount_point);

    SdCard(const SdCard&) = delete;
    SdCard& operator=(const SdCard&) = delete;

    /// Mount the volume. `false` when no card answered — which is not fatal: `present()` keeps reporting
    /// the truth, and every session is refused with that reason until a card does.
    bool mount();

    /// Whether a card answers right now. Asked live, because a card can be pulled out between messages.
    bool present() const;

    /// The card's used fraction, in percent — `0` when it cannot be known, which includes "no card".
    unsigned percent_used() const;

    /// Open a new session file for records of exactly `record_size` bytes.
    ///
    /// Refused — `false`, and nothing written — when the size is zero, a session is already open, no card
    /// answers, or the file cannot be created. A session a power loss left open is sealed first, so an
    /// open session is never shared by two recordings.
    bool open_session(std::size_t record_size);

    /// Whether a session is open — the file exists and `append` will take a record.
    bool session_open() const { return file_ != nullptr; }

    /// Append one record: exactly the `record_size` bytes `open_session` was given, verbatim.
    ///
    /// The bytes are the caller's — this driver has no opinion about what a record *means*, which is what
    /// lets a recorder serialise its own message and keeps the file's layout out of a card driver.
    /// `false` when no session is open, the pointer is null, or the write or its flush failed. A write
    /// that fails part-way leaves a short trailing record, and the count below never counts it: half a
    /// record is not a record.
    bool append(const std::uint8_t* record);

    /// The open session's record count, **derived from the file's size**.
    ///
    /// Not a counter kept beside the file: a counter is a second truth, and the moment the two disagree
    /// the file is right. A partial trailing record is dropped by the division, so a power cut mid-record
    /// costs that record and nothing else. After `seal()` this still reports what the session held.
    unsigned sample_count() const;

    /// Seal the open session: flush, close, and give the file its final name.
    ///
    /// A no-op when no session is open, so a caller may stop a session it never started. A rename that
    /// fails — a card pulled out at exactly this moment — leaves the file under its open name, and the
    /// next boot's `recover()` seals it then. That is the failure this design chooses: a session that is
    /// late is recoverable, and one that is renamed while still open is not.
    void seal();

    /// Seal a session that a power loss left open. Call once, at startup, before anything is appended.
    ///
    /// It renames `<mount>/session.open` to the next free sealed name and does nothing when there is no
    /// orphan. Idempotent, so calling it again — or from `open_session` — costs one `stat`.
    void recover();

private:
    /// The mount point as given, with any trailing slash trimmed, so a joined path never doubles one.
    char mount_point_[kMaxMountPoint] = {};
    /// `<mount>/session.open` — built once, and the handle's referent in the host test.
    char open_path_[kMaxPath] = {};
    FileHandle file_ = nullptr;
    std::size_t record_size_ = 0;
    /// The last count `sample_count()` derived, so a sealed session still reports what it held —
    /// `mutable` because deriving it is a query, and a query that changed its answer after a `seal()`
    /// would be one a caller cannot use.
    mutable unsigned last_count_ = 0;
};

}  // namespace sd_card

