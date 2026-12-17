# Native Linux build. uv installs the compiler and MAX libraries only.
MOJO ?= .venv/bin/mojo
MOJOFLAGS ?= -O3
AA_LIB := target/release/libaa_io.a
SOURCES := $(shell find src/alphaarena -name '*.mojo')
RUST_SOURCES := $(shell find crates games -name '*.rs' -o -name Cargo.toml)
TESTS := $(patsubst tests/%.mojo,target/tests/%,$(wildcard tests/*.mojo))
GAMES := deckbuilder hextrade solitaire
TOOLS := $(foreach game,$(GAMES),target/release/$(game)-bench target/release/$(game)-balance) target/release/solitaire-search-report
BUILD = $(MOJO) build $(MOJOFLAGS) -I src -Xlinker $(AA_LIB)

.PHONY: all setup build tools test rust
all: build

setup:
	uv venv --allow-existing --python 3.12 .venv
	uv pip install --python .venv/bin/python mojo==1.2.0 max-core==26.7.0 max-mojo-libs==26.7.0

rust:
	cargo build --locked --workspace --release

target/release/.arena-rust: Cargo.lock Cargo.toml $(RUST_SOURCES)
	cargo build --locked --workspace --release
	touch $@

build: target/release/alphaarena

target/release/alphaarena: src/main.mojo $(SOURCES) target/release/.arena-rust
	$(BUILD) $< -o $@

tools: $(TOOLS)

target/release/%-bench: games/%/tools/bench.mojo $(SOURCES) target/release/.arena-rust
	$(BUILD) $< -o $@

target/release/%-balance: games/%/tools/balance.mojo $(SOURCES) target/release/.arena-rust
	$(BUILD) $< -o $@

target/release/solitaire-search-report: games/solitaire/tools/search.mojo $(SOURCES) target/release/.arena-rust
	$(BUILD) $< -o $@

target/tests/%: tests/%.mojo $(SOURCES) target/release/.arena-rust
	mkdir -p target/tests
	$(BUILD) $< -o $@

test: build $(TESTS) tools
	cargo test --locked --workspace
	@set -e; for test in $(TESTS); do echo "Running $$test"; "$$test"; done
	bash tests/cli.sh
	bash tests/tools.sh

.PHONY: test-learning test-gpu
test-learning: build
	bash tests/learning.sh

test-gpu: build target/tests/model
	./alphaarena check-gpu --quick
	target/tests/model --gpu
