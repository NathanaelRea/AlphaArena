#!/usr/bin/env bash
# Builds and tests everything behind docs/oracles.md: the two standalone game packages (rules,
# solvers, oracles), their simulators through `alphaarena check`, and the Python harness.
# Run from anywhere; needs cargo and, for the simulator checks, a built ./alphaarena (`uv run aa build`).
set -euo pipefail
cd "$(dirname "$(readlink -f "$0")")/../.."

for game in connect_four tic_tac_toe; do
    cargo build --release --locked --manifest-path "games/$game/Cargo.toml"
    cargo test --release --locked --manifest-path "games/$game/Cargo.toml"
done

if [[ -x target/release/alphaarena ]]; then
    for game in connect_four tic_tac_toe; do
        ./alphaarena check "configs/$game.toml" --games 200 --json - >/dev/null
        ./alphaarena check "configs/$game.toml" --games 50 --json - \
            --set simulator.kind=pipe \
            --set "simulator.command=[\"games/$game/target/release/${game//_/-}-server\",\"--stdio\"]" >/dev/null
        echo "alphaarena check passed: $game (capi and pipe)"
    done
else
    echo "skipping alphaarena checks: target/release/alphaarena is not built (uv run aa build)"
fi

python3 -m unittest benchmarks.oracles.tests.test_oracles
echo "Oracle games and harness tests passed"
