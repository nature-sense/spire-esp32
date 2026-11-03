# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (c) 2026 NatureSense
#
# sd_card's **host test build** — the component compiled and run on this machine, with no board, no chip,
# no IDF and no card.
#
# The whole trick is one line below: `test/` goes on the include path *ahead* of the component's own
# `include/`. The seam is the one thing included with **angle brackets** — `<sd_card_bus.hpp>` — and that
# is deliberate, because an angle-bracket include is resolved by the include path and a quoted one is
# resolved beside the including file. A quoted seam would always find the real header sitting next to
# `sd_card.hpp`, and this build would be a firmware build with a host compiler.
#
# Nothing else about the component changes — the session logic under test is the same translation unit the
# firmware compiles.
#
#   cmake -S <this dir> -B <this dir>/build && cmake --build <this dir>/build && ctest --test-dir <this dir>/build

cmake_minimum_required(VERSION 3.16)
project(sd_card_test CXX)

# C++20, not because this component needs it but because the library does: the dataflow framework it ships
# is C++20, so every harness here is built at the same standard as a chip build (ESP-IDF compiles C++ at
# gnu++2b for chip targets).
set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)

enable_testing()

add_executable(sd_card_test
    sd_card_test.cpp
    ../src/sd_card.cpp
)

# The fake first — that order *is* the seam — then the component's own headers.
target_include_directories(sd_card_test PRIVATE
    ${CMAKE_CURRENT_SOURCE_DIR}
    ${CMAKE_CURRENT_SOURCE_DIR}/../include
)

target_compile_options(sd_card_test PRIVATE -Wall -Wextra)

add_test(NAME sd_card COMMAND sd_card_test)
