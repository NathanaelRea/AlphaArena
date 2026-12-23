#!/usr/bin/env bash
# Reproduce the four Skirmish balance experiments with disjoint validation panels.
set -euo pipefail
out=${1:?supply a fresh experiment directory}
jobs=${JOBS:-2}
mkdir -p "$out"
run_experiment() {
    local name=$1 start=$2 bot=$3 rule=$4
    shift 4
    local cfg="$out/$name.toml"
    sed -e "s/eval_start = 0/eval_start = $start/" \
        -e 's/eval_count = 512/eval_count = 16384/' \
        -e "s/bot = \"reply\"/bot = \"$bot\"/" \
        -e 's/d_model = 64/d_model = 32/' -e 's/n_layers = 2/n_layers = 1/' \
        -e 's/n_heads = 4/n_heads = 2/' -e 's/head_hidden = 128/head_hidden = 64/' \
        -e '/^actor_device/a learner_threads = 2\nactor_threads = 1' \
        -e '/^opening =/a scoring = "standard"' configs/skirmish.toml > "$cfg"
    python3 -m benchmarks.rules "$cfg" --rule "$rule" --base standard --variants "$@" \
        --games 4096 --out "$out/$name-screen"
    python3 -m benchmarks.rules.adapt "$out/$name-screen" --out "$out/$name" \
        --seed 8000 --replicas 6 --steps 420000 --games 1024 --jobs "$jobs"
    python3 -m benchmarks.rules.relay "$out/$name"
}
run_experiment one 24096 tactical opening guard handicap slow relay_delay burst_delay
run_experiment both 30000 reply opening both_delay
run_experiment scoring 40000 tactical scoring fresh_brace arrival
run_experiment contested 60000 tactical scoring contested
python3 -m benchmarks.rules.layouts configs/skirmish.toml --start 10000 --out "$out/layouts.json"
# Count each layout once, from each seat, against an identical copy and a bot.
player="$out/one/8000/0/checkpoints/latest.aa"
for name in self tactical; do
    opponent=$player
    if [ "$name" = tactical ]; then opponent=reference; fi
    for seat in 0 1; do
        file="$out/layouts-$name-$seat.json"
        ./alphaarena eval "$out/one.toml" --player "$player" --opponent "$opponent" \
            --seeds "$out/layouts.json" --seat "$seat" --record-actions --json "$file"
        python3 -m benchmarks.audit "$file" --replay "$out/one.toml" > "$file.checked"
    done
done
