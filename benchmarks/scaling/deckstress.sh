#!/usr/bin/env bash
# Use every model from learning rate confirmation to challenge the fixed cap.
set -euo pipefail
root=${1:?decktrain directory}
seed=${2:?training seed 3004 to 3019}
[[ $seed =~ ^30(0[4-9]|1[0-9])$ ]] || exit 2
cfg=target/turn-cap/deckbuilder.toml
mkdir -p "$root/stress"
for arm in full slow; do
    for level in 0 5; do
        name="$arm-$seed-$level"
        file="$root/stress/$name"
        ./alphaarena eval "$cfg" --player "$root/$arm-$seed/checkpoints/latest.aa" \
            --seeds 1000 --set seeds.eval_start=74000 --set seeds.eval_count=1000 \
            --device cpu --settings ascension="$level" --quiet --record-actions --json "$file.json"
        python3 -m benchmarks.audit.compare "$root/$name.json" "$file.json" \
            --cutoff-replay configs/deckbuilder.toml "$cfg" > "$file.changes"
    done
done
