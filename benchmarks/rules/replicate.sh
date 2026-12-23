#!/usr/bin/env bash
# Freeze a new layout split, then compare two teaching recipes across 16 seeds.
set -euo pipefail
cfg=${1:?supply Skirmish config}
out=${2:?supply fresh output folder}
solver=${3:-target/release/examples/regret}
mkdir -p "$out"
if [ ! -e "$out/held.json" ]; then
    python3 -m benchmarks.rules.layouts "$cfg" --start 10000 --out "$out/boards.json"
    python3 - "$out" <<'PY'
from optimizer.store import read, write
from pathlib import Path
import sys,random
root=Path(sys.argv[1])
seeds=read(root/"boards.json")
random.Random(40123).shuffle(seeds)
write(root/"held.json",seeds[600:1200])
PY
fi
if [ ! -e "$out/data/summary.json" ]; then
    python3 -m benchmarks.rules.correct "$cfg" --solver "$solver" \
        --games 12288 --holdout "$out/held.json" --out "$out/data"
fi
for bot in tactical reply greedy; do
    sed "/^\[settings.eval\]/,/^\[seeds\]/s/^bot = .*/bot = \"$bot\"/" "$cfg" > "$out/$bot.toml"
done
for seed in {9500..9515}; do
    root="$out/$seed"
    for arm in primary aggregate; do
        folder="$root/$arm"
        data=(--data "$out/data/corrected.jsonl")
        if [ "$arm" = aggregate ]; then
            if [ ! -e "$root/student/summary.json" ]; then
                python3 -m benchmarks.rules.correct "$cfg" --solver "$solver" \
                    --holdout "$out/held.json" --games 12288 --out "$root/student" \
                    --teacher "$root/primary/checkpoints/latest.aa"
            fi
            data+=(--data "$root/student/corrected.jsonl")
        fi
        ./alphaarena clone "$cfg" "${data[@]}" --run-dir "$folder" --epochs 12 \
            --set train.seed="$seed" --set distill.seed="$seed" \
            --set train.ema_decay=0.95 --set distill.pretrain_minibatch=256
        for bot in tactical reply greedy; do
            if [ -e "$folder/$bot/report.json" ]; then continue; fi
            python3 -m benchmarks.rules.regret "$out/$bot.toml" "$folder/checkpoints/latest.aa" \
                --out "$folder/$bot" --holdout "$out/held.json" --solver "$solver"
        done
    done
done
