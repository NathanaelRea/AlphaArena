#!/usr/bin/env bash
# Compare two pairs of demonstrations on boards excluded from all cloning labels.
set -euo pipefail
cfg=${1:?supply a Skirmish config}
out=${2:?supply output directory with held.json and data}
solver=${3:-target/release/examples/regret}
for seed in {9400..9407}; do
    root="$out/$seed"
    mkdir -p "$root"
    arms="control corrected"
    if ((seed%2)); then arms="corrected control"; fi
    for stage in primary followup; do
        data="$out/data"
        if [ "$stage" = followup ]; then
            data="$root/student"
            if [ ! -e "$data/summary.json" ]; then
                python3 -m benchmarks.rules.correct "$cfg" --solver "$solver" \
                    --holdout "$out/held.json" --games 12288 --out "$data" \
                    --teacher "$root/primary-corrected/checkpoints/latest.aa"
            fi
        fi
        for arm in $arms; do
            folder="$root/$stage-$arm"
            if [ -e "$folder/regret/report.json" ]; then continue; fi
            ./alphaarena clone "$cfg" --data "$data/$arm.jsonl" --run-dir "$folder" \
                --epochs 12 --set train.seed="$seed" --set distill.seed="$seed" \
                --set train.ema_decay=0.95 --set distill.pretrain_minibatch=256
            python3 -m benchmarks.rules.regret "$cfg" "$folder/checkpoints/latest.aa" \
                --out "$folder/regret" --holdout "$out/held.json" --solver "$solver"
        done
    done
done
