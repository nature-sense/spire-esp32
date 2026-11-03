# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (c) 2026 NatureSense
#
# ble - a **framework**: a GATT peripheral over the nimBLE host, with FlatBuffers-typed values.
#
# A library, not a driver (see ../toolkit/CMakeLists.txt): it has no pins and no board. The radio
# beneath the host - on this board the ESP32-C5 over SDIO, through esp_hosted - and the decision to
# enable CONFIG_BT_NIMBLE_ENABLED are the application's. REQUIRES names `bt` (the IDF component that
# carries nimBLE) and `flatbuffers` (the vendored runtime `ble_flatbuffers.hpp` includes) and nothing
# else.

set(SPIRE_COMPONENT_KIND library)

idf_component_register(
    SRCS
        "src/ble.cpp"
        "src/ble_nimble.cpp"
    INCLUDE_DIRS "include"
    REQUIRES bt flatbuffers
)
