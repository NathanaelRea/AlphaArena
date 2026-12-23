#!/usr/bin/env bash
# Estimate how dash scoring interacts with starting energy.
set -euo pipefail
cfg=${1:?supply a Skirmish config with fixed opening and scoring}
out=${2:?supply an experiment directory}
mkdir -p "$out"
for opening in standard slow; do
    sed -e "s/^opening = .*/opening = \"$opening\"/" "$cfg" > "$out/$opening.toml"
    python3 -m benchmarks.rules.search "$out/$opening.toml" --out "$out/$opening" \
        --limits benchmarks/rules/skirmish-limits.json --rule scoring --values standard grounded \
        --seed 9700 --jobs "${JOBS:-3}" --replicas 8 --steps 2400000 --games 1024 --offset 6000
done
python3 -m benchmarks.rules.factorial "$out"
