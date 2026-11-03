# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (c) 2026 NatureSense
#
# ble's **host test build** - the model compiled and run on this machine, with no board, no chip,
# no nimBLE and no IDF.
#
# The trick is the same one sen66 uses: `test/` goes on the include path *ahead* of the component's
# own `include/`. The seam is the one thing included with **angle brackets** - <ble_host.hpp> - so
# that order decides which one is seen: this directory's fake, which records every call and answers
# from a script. A quoted include would resolve beside `ble.hpp` and always find the real seam,
# turning this into a firmware build with a host compiler.
#
# Nothing else about the component changes - the model under test is the same translation unit the
# firmware compiles. The nimBLE binding (`src/ble_nimble.cpp`) is not built here: it is guarded by
# CONFIG_BT_NIMBLE_ENABLED and needs a chip.
#
#   cmake -S <this dir> -B <this dir>/build && cmake --build <this dir>/build && ctest --test-dir <this dir>/build

cmake_minimum_required(VERSION 3.16)
project(ble_test CXX)

# C++20, at the same standard as a chip build (ESP-IDF compiles C++ at gnu++2b for chip targets).
set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)

enable_testing()

add_executable(ble_test
    ble_test.cpp
    ../src/ble.cpp
)

# The fake first - that order *is* the seam - then the component's own headers.
target_include_directories(ble_test PRIVATE
    ${CMAKE_CURRENT_SOURCE_DIR}
    ${CMAKE_CURRENT_SOURCE_DIR}/../include
)

target_compile_options(ble_test PRIVATE -Wall -Wextra)

add_test(NAME ble COMMAND ble_test)
