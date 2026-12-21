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
	uv sync --locked --python 3.12
	ln -sf ../../alphaarena .venv/bin/alphaarena

rust:
	cargo build --locked --workspace --release

target/release/.arena-rust: Cargo.lock Cargo.toml $(RUST_SOURCES)
	cargo build --locked --workspace --release
	touch $@

build: target/release/alphaarena

target/release/alphaarena: src/main.mojo $(SOURCES) target/release/.arena-rust
	@set -e; bin=$@.$$$$; trap 'rm -f "$$bin"' EXIT; $(BUILD) $< -o "$$bin"; mv -f "$$bin" $@

tools: $(TOOLS)

target/release/%-bench: games/%/tools/bench.mojo $(SOURCES) target/release/.arena-rust
	$(BUILD) $< -o $@

target/release/%-balance: games/%/tools/balance.mojo $(SOURCES) target/release/.arena-rust
	$(BUILD) $< -o $@

target/release/solitaire-search-report: games/solitaire/tools/search.mojo $(SOURCES) target/release/.arena-rust
	$(BUILD) $< -o $@

target/release/model-speed: benchmarks/speed/model.mojo $(SOURCES) target/release/.arena-rust
	$(BUILD) $< -o $@

target/tests/%: tests/%.mojo $(SOURCES) target/release/.arena-rust
	mkdir -p target/tests
	$(BUILD) $< -o $@

test: build $(TESTS) tools
	uv run python -m unittest discover -s tests -p "test_*.py"
	uv run python -m unittest optimizer.test_budget
	uv run python -m unittest discover -s benchmarks/league_history/tests -t .
	uv run python -m unittest discover -s benchmarks/transfer/tests
	cargo test --locked --workspace
	@set -e; for test in $(TESTS); do echo "Running $$test"; "$$test"; done
	bash tests/cli.sh
	bash tests/teacher.sh
	bash tests/tools.sh

.PHONY: test-learning test-gpu test-oracles test-openspiel
test-oracles: build
	bash benchmarks/oracles/test.sh

test-openspiel: build
	games/openspiel/run -m unittest discover -s games/openspiel/tests

test-learning: build
	bash tests/learning.sh

test-gpu: build target/tests/model
	./alphaarena check-gpu --quick
	target/tests/model --gpu
