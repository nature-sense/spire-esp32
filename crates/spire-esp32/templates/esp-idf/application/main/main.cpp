// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

__DESCRIPTION_BLOCK__// The application's entry point — and the one file in this project that is not a component.
//
// ESP-IDF calls `app_main` once, on the main task, after the scheduler is running. What belongs here is
// the composition's **wiring**: the board facts (pins, buses, addresses), the units spawned with what
// they need, and the loop or timer that drives them. What a unit *is* — its class, its state and what it
// does with a message — lives in that unit's own component under `components/`, which this file spawns
// rather than contains.
//
// **The architecture belongs to the component library this project is built against**: it says in its
// hints how the framework is meant to be used, and reading those is what makes what is written here the
// library's idiom rather than a guess.
//
// **The spawns below are the scaffold's when a design was reviewed**, and they are a transcription of
// it rather than a decision: each actor is built with the peers whose refs it holds, a receiver is
// spawned before its sender, and an actor on a cycle takes the scheduler's registry instead — the one
// wiring a ref cannot express. Every argument list matches the constructor its header declares, one
// parameter at a time, which is what makes the two agree.
//
// **The board facts are the board's, and they are transcribed rather than invented.** Where this
// project's board entry in the catalogue states a bus's pins, `main/board.hpp` opens that bus on those
// pins and this file calls the opener — a device is handed a handle that is open, not a zero. Where the
// entry states no pins there is nothing to transcribe, and the `TODO` stands as the one thing left to
// fill. A scaffold that had no design leaves this function empty, and the architecture is then the
// library's to state.

#include <esp_log.h>

namespace {
constexpr const char* kTag = "spire-idf-application";
}  // namespace

extern "C" void app_main() {
    ESP_LOGI(kTag, "nothing to do yet: no unit is spawned and the wiring is empty");
}
