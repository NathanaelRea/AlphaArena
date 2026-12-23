#!/usr/bin/env bash
# Run from the repository root after building AlphaArena.
set -euo pipefail
out=${1:?supply a fresh output directory}
mkdir -p "$out"
cfg=configs/commitment.toml
for seed in {9000..9007}; do
    for arm in current pool random; do
        extra=()
        case $arm in
            pool) extra=(--set selfplay.current=0.25 --set selfplay.snapshot=0.75 --set selfplay.pool_size=15) ;;
            random) extra=(--set selfplay.current=0.0 --set selfplay.random=1.0) ;;
        esac
        ./alphaarena train "$cfg" --run-dir "$out/$arm-$seed" --set train.seed="$seed" "${extra[@]}"
    done
done
python3 games/commitment/audit.py "$out"

for seed in {9100..9115}; do
    ./alphaarena train "$cfg" --set train.seed="$seed" --run-dir "$out/replication/current-$seed"
done
python3 games/commitment/audit.py "$out/replication" --replication
