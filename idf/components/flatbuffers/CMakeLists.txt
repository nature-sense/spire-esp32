# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (c) 2026 NatureSense
#
# flatbuffers — the **vendoring wrapper** for Google FlatBuffers, the serialisation the `ble`
# component's optional typed values are built and read with (`ble_flatbuffers.hpp`).
#
# This is not one of the library's product components, and it states no `SPIRE_COMPONENT_KIND`: it
# ships nobody's protocol and nobody's algorithm, it only vendors somebody else's headers. It exists
# so that FlatBuffers is **present and pinned** rather than fetched from a component registry at
# configure time — a build that reaches the network for a dependency is a build that fails on a bench
# with no wifi. That is why `ble` REQUIRES this component by name instead of declaring a managed
# dependency on a registry package.
#
# Vendored: the **header-only runtime** of FlatBuffers (`flatbuffers/flatbuffers.h` and the fifteen
# headers it includes — the builder and the verifier), at tag `v24.3.25`. The schema compiler
# (`flatc`), reflection and the IDL parser are **not** vendored: `ble_flatbuffers.hpp` never includes
# them, and a header that ships is a header that has to keep compiling. The headers under
# `include/flatbuffers/` are upstream's, byte for byte, and are upgraded by replacing them — do not
# edit them here.
#
# See `README.md` beside this file for provenance, and `LICENSE` for the Apache-2.0 terms the
# vendored headers carry.

# Header-only: no `SRCS`. The component exists to put `include/` on the include path of whoever
# REQUIRES it, and to be discovered as a sibling of `ble` under the library's `components/`.
idf_component_register(INCLUDE_DIRS "include")
