#!/usr/bin/env bash
# Retain the original tactical examples when adding student-state labels.
set -euo pipefail
cfg=${1:?supply the original config}
out=${2:?supply the completed clone experiment}
solver=${3:-target/release/examples/regret}
for seed in {9400..9407}; do
    root="$out/$seed"
    arms="control corrected"
    if ((seed%2)); then arms="corrected control"; fi
    for arm in $arms; do
        folder="$root/aggregate-$arm"
        if [ -e "$folder/regret/report.json" ]; then continue; fi
        ./alphaarena clone "$cfg" --data "$out/data/corrected.jsonl" \
            --data "$root/student/$arm.jsonl" --run-dir "$folder" \
            --epochs 12 --set train.seed="$seed" --set distill.seed="$seed" \
            --set train.ema_decay=0.95 --set distill.pretrain_minibatch=256
        python3 -m benchmarks.rules.regret "$cfg" "$folder/checkpoints/latest.aa" \
            --out "$folder/regret" --holdout "$out/held.json" --solver "$solver"
    done
done
