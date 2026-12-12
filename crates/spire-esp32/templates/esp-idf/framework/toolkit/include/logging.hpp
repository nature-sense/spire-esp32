// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

#pragma once

// One way to say what a unit is doing — on the chip, and on this machine.
//
// ESP-IDF's `esp_log.h` is the right logger on the board: a tag, a level and a timestamp the
// console already prints, and an output the Monitor window shows over the same serial line. It is
// *not* available to the host tests, and a unit that logs would otherwise need two code paths —
// and a second path is a second thing that can disagree with what actually runs on the board.
//
// So the macros below are the one seam: `ESP_LOGx` on target, a `stderr` line of the **same
// structure** on the host — `I (sensor) sample taken: pm2_5=4`. A host test can then assert on the
// line a person will read in the monitor, instead of on a string that only exists in the test.
//
// The rules these macros exist to make easy (see `SPIRE.md` §Logging):
//
//   * a **driver** never logs: it reports failure by returning false, and the unit above it decides
//     what that failure means. A driver that logs has decided for every caller, and it has done so
//     in the one place a host test cannot see;
//   * a **unit** logs its transitions, not its chatter: one line when it starts, one per event
//     that changed something, and an error line when it refused;
//   * the **tag** names the unit ("clock", "sensor", "hub", "storage") — never a file or a class —
//     and lives in the unit's own translation unit as `kTag`, so the name appears once.
//
// A unit's file therefore starts like this:
//
//   #include <logging.hpp>
//
//   namespace {
//   constexpr char kTag[] = "clock";   // the unit's name in the monitor
//   }
//
//   void Clock::start() {
//       SPIRE_LOGI(kTag, "started, %u Hz", rate);
//   }
//
// Level choice, in one line each: **I** is "a state changed" (started, sample, session sealed),
// **W** is "kept going, but not as asked" (a retry, a fallback), **E** is "refused" (a unit that
// will not start, a write that failed). If a line is only useful while debugging, it is **D**.

#ifdef ESP_PLATFORM
#include <esp_log.h>
#endif

#include <cstdio>

// `__VA_ARGS__` is empty for a message with no values, and the comma has to go with it — which is
// what `__VA_OPT__` says and what the chip side's `ESP_LOGx` already handles itself.
#ifdef ESP_PLATFORM

#define SPIRE_LOGI(tag, fmt, ...) ESP_LOGI(tag, fmt, ##__VA_ARGS__)
#define SPIRE_LOGW(tag, fmt, ...) ESP_LOGW(tag, fmt, ##__VA_ARGS__)
#define SPIRE_LOGE(tag, fmt, ...) ESP_LOGE(tag, fmt, ##__VA_ARGS__)
#define SPIRE_LOGD(tag, fmt, ...) ESP_LOGD(tag, fmt, ##__VA_ARGS__)

#else

// The host line keeps the chip's structure — level letter, tag in parentheses, message — and drops
// the timestamp, which is the one part a test could not assert anyway.
#define SPIRE_LOG_AT(letter, tag, fmt, ...) \
    std::fprintf(stderr, "%c (%s) " fmt "\n", letter, tag __VA_OPT__(, ) __VA_ARGS__)

#define SPIRE_LOGI(tag, fmt, ...) SPIRE_LOG_AT('I', tag, fmt __VA_OPT__(, ) __VA_ARGS__)
#define SPIRE_LOGW(tag, fmt, ...) SPIRE_LOG_AT('W', tag, fmt __VA_OPT__(, ) __VA_ARGS__)
#define SPIRE_LOGE(tag, fmt, ...) SPIRE_LOG_AT('E', tag, fmt __VA_OPT__(, ) __VA_ARGS__)
#define SPIRE_LOGD(tag, fmt, ...) SPIRE_LOG_AT('D', tag, fmt __VA_OPT__(, ) __VA_ARGS__)

#endif
