#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Build the on-device bridge that an `apple_foundation_models` LLM profile runs.
#
# Foundation Models is a Swift framework, so the helper is Swift: `swiftc` produces one
# binary and `spire-core` runs it per request (one JSON object in, one out — see
# `main.swift`). Nothing here is needed to build Spire itself, only to use the on-device
# provider, which is why the binary is not checked in.
#
# macOS 26 or later: the framework does not exist before it, and the source will not
# compile there.
set -eu
cd "$(dirname "$0")"
xcrun --sdk macosx swiftc -O -o spire-afm-bridge main.swift
echo "built $(pwd)/spire-afm-bridge"
echo "put it on PATH, or point the profile's api_url at this path"
