#!/usr/bin/env bash
# Replicate every size trial on the new panel, with extra checks of the flagged policy.
set -euo pipefail
out=${1:?decktrain output directory}
cfg=configs/deckbuilder.toml
mkdir -p "$out/confirm"
for run in compact-3003 compact-3002 compact-3000 compact-3001 sampled; do
    levels=(0 5)
    flags=()
    model=$run
    if [[ $run == compact-3003 ]]; then levels=(0 5 1 2 3 4); fi
    if [[ $run == sampled ]]; then model=compact-3003; flags=(--sample); fi
    for level in "${levels[@]}"; do
        file="$out/confirm/$run-$level"
        ./alphaarena eval "$cfg" --player "$out/$model/checkpoints/latest.aa" --seeds 2000 \
            --set seeds.eval_start=87000 --set seeds.eval_count=2000 --device cpu \
            --settings ascension="$level" --record-actions --json "$file.json" --quiet "${flags[@]}"
        python3 -m benchmarks.audit "$file.json" --replay "$cfg" --allow-cutoffs > "$file.checked"
    done
done
