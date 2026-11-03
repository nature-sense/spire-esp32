# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (c) 2026 NatureSense
#
# sd_card — a **driver**: one device, one interface.
#
# `REQUIRES` is empty, and that is a statement rather than an omission: this driver's interface is not a
# register protocol but the **filesystem**, and everything it names — `fopen`, `fwrite`, `fflush`,
# `fclose`, `stat`, `rename` — is newlib, which a mount is what makes real. The two IDF components that
# mount a card are `fatfs` and `sdmmc`, and they arrive with the mount itself: see the TODO in
# `include/sd_card_bus.hpp`, which is the one place in this component that may name them.

# What this component **is**, stated rather than guessed. The same rule the project follows with
# `SPIRE_PROJECT_STRUCTURE`: nothing else in the tree says which kind of component this is.
set(SPIRE_COMPONENT_KIND driver)

idf_component_register(
    SRCS "src/sd_card.cpp"
    INCLUDE_DIRS "include"
)
