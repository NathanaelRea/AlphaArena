#!/usr/bin/env bash
# End-to-end smoke test of the Catanatron benchmark through AlphaArena itself (run from the repository root):
# the adapter's own tests, then the schema, the protocol check, the bench, both baselines and a tiny
# training run with self-play against the library's bots, all over the pipe transport.
#   bash games/catanatron/tests/smoke.sh
set -euo pipefail
step() { echo "smoke: $*" >&2; }
cfg=configs/catanatron.toml
python=games/catanatron/.venv/bin/python
if [[ ! -x $python ]]; then
    echo "Catanatron is not installed: uv sync --locked --project games/catanatron" >&2
    exit 1
fi
test -x target/release/alphaarena || { echo "Build AlphaArena first: uv run aa build" >&2; exit 1; }
dir=$(mktemp -d)
trap 'rm -rf -- "$dir"' EXIT

step "adapter tests"
"$python" -m unittest discover -s games/catanatron/tests

step "schema, check, bench"
./alphaarena schema "$cfg" --json "$dir/schema.json" >/dev/null
jq -e '.game == "catanatron"' "$dir/schema.json" >/dev/null
./alphaarena check "$cfg" --games 4 --snapshot-tests 4 --json "$dir/check.json" >/dev/null
jq -e '.ok and .n_failures == 0 and .random_play.errors == 0 and .error_path == "ok"
       and .reference_bot.vs_random.win_rate > 0.5' "$dir/check.json" >/dev/null
./alphaarena check-determinism "$cfg" --games 2 --snapshot-tests 4 >/dev/null
./alphaarena bench "$cfg" --envs 4 --seconds 0.5 >/dev/null

step "baselines"
# One seat against three Catanatron bots: the value bot holds its fair share against itself, random does not.
./alphaarena eval "$cfg" --player reference --seeds 4 --json "$dir/reference.json" >/dev/null
./alphaarena eval "$cfg" --player random --seeds 4 --json "$dir/random.json" >/dev/null
jq -e '.errors == 0' "$dir/reference.json" "$dir/random.json" >/dev/null
# The same seat against a different library bot, chosen with one option.
./alphaarena eval "$cfg" --player random --seeds 4 --set simulator.options.bot=weighted >/dev/null

step "training"
# A tiny PPO run: self-play with the library's bots in some seats, then the checkpoint plays them.
small=(--set model.d_model=32 --set model.n_layers=1 --set model.head_hidden=32 --set train.device=cpu
    --set train.actor_device=cpu --set eval.device=cpu
    --set settings.train.vps_to_win=4 --set settings.eval.vps_to_win=4)      # short games: first to 4 points
./alphaarena train "$cfg" --run-dir "$dir/run" "${small[@]}" --set train.total_updates=2 \
    --set train.steps_per_update=256 --set train.minibatch=64 --set train.n_actors=1 --set train.envs_per_actor=4 \
    --set eval.games=2 --set eval.every=1 --set eval.envs=2 --set 'eval.opponents=["reference"]' >/dev/null
test -s "$dir/run/checkpoints/latest.aa"
./alphaarena eval "$cfg" --player "$dir/run" --seeds 4 "${small[@]}" --json "$dir/trained.json" >/dev/null
jq -e '.errors == 0' "$dir/trained.json" >/dev/null
echo 'Catanatron smoke test passed'
