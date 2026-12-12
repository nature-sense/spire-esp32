# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (c) 2026 NatureSense
#
# toolkit — the task seam, and the logging seam: `spire::Task` and `SPIRE_LOGx`.
#
# Both application frameworks stand on the task seam. A dataflow actor's loop and a mailbox actor's
# loop are both "a function running on a task of its own with a known stack", and that is the whole
# of what they share. It therefore REQUIRES nothing — in particular it does not require `ramen`: the
# moment it depended on one framework, the other would have to depend on it too.
#
# `include/logging.hpp` is header-only on purpose: it is `ESP_LOGx` on a chip and a `stderr` line of
# the same structure on a host, so a unit that logs compiles in both builds with no second code path.
# There is no source file for it to add — the header *is* the whole of it.
#
# The implementation is in `src/task.cpp` (every call in it is a FreeRTOS one, so it is not a
# template and has no business in a header), which also means `idf.py build` compiles this component
# rather than merely registering its include path.

set(SPIRE_COMPONENT_KIND library)

idf_component_register(
    SRCS "src/task.cpp"
    INCLUDE_DIRS "include"
)
