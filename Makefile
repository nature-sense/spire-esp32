# spire-esp32 monorepo — Rust core (crates/spire-esp32) + Swift UI (ui/swift).
#
# Targets:
#   make rust      — build the Rust crate (libspire_esp32.dylib + spire-esp32 bin)
#   make swift     — build the Swift UI executable
#   make app       — build everything + assemble build/Spire.app (double-clickable)
#   make run       — assemble + launch the app
#   make run-idf   — assemble + launch it **with an exported ESP-IDF environment** — the app resolves one
#                    itself when it has none, so this is for *choosing* one
#                    (`build/run-with-idf.sh --check` proves the environment;
#                    `build/run-with-idf.sh -- <command>` runs a command in it)
#   make test      — run Rust + Swift tests (formatting is checked first)
#   make verify-components — fail if any shipped SPIRE.component.yaml is not the render of the record
#                    the library's graph holds (Phase 4 of docs/graph-single-source-of-truth-plan.md);
#                    reads a copy of the store, so the app may be running
#   make llm-log   — follow the LLM's activity live (one line per exchange; `make llm-log ARGS=--all` for everything)
#   make fmt       — format this repo's Rust crate
#   make fmt-check — fail if anything in this repo is unformatted
#   make clean     — remove build artifacts
#
# spire-core sits next to this repo as a path dependency (see Cargo.toml). It is
# a separate repository and is deliberately NOT formatted or checked from here.

.PHONY: rust swift app run run-idf test fmt fmt-check clean llm-log verify-components

rust:
	cargo build --release -p spire-esp32

swift:
	cd ui/swift && swift build

app:
	@./build/assemble-app.sh

run: app
	@open ./build/Spire.app

# The same app, launched with an ESP-IDF environment resolved *first*, so that a chip build inside it runs
# in an environment a person chose rather than the one the app resolves for itself when it has none. This
# execs the binary instead of `open`, so the app inherits the environment.
run-idf: app
	@./build/run-with-idf.sh

fmt:
	cargo fmt

fmt-check:
	cargo fmt --check

test: fmt-check

	cargo test -p spire-esp32
	cd ui/swift && swift test

# Every shipped SPIRE.component.yaml has to be `render(graph)` of the record the library holds. Runs
# over a **copy** of the store, so the app may be running; a stale copy is regenerated rather than
# edited (`SPIRE_REPAIR=1 cargo run -p spire-esp32 --example reconcile_component_specs`).
verify-components:
	@rm -rf /tmp/spire-verify && mkdir -p /tmp/spire-verify
	@if [ -d idf/.spire/data ]; then cp -R idf/.spire/data /tmp/spire-verify/data; fi
	@SPIRE_DATA_DIR=/tmp/spire-verify/data cargo run -q -p spire-esp32 --example reconcile_component_specs -- --verify

clean:
	cargo clean
	rm -rf build/Spire.app
	cd ui/swift && swift package clean || true

# Follow the LLM's activity as it happens: intent → tool → the prompt it sent →
# what came back, in how long, for how many tokens. Reads the same log the app
# writes (~/.spire/spire-esp32/logs/spire-ui.log), so it works while the app is
# running. Pass ARGS=--all to see every line, ARGS="--once -n 200" for a dump.
llm-log:
	@./tools/llm-tail.sh $(ARGS)
