#!/usr/bin/env bash
# Extend the plain runs from hextrade.sh to match the longer micro runs.
set -euo pipefail
out=${1:?existing hextrade.sh output directory}
micro=${2:?directory with full micro runs named 2000, 2001 and 2002}
cfg=configs/hextrade.toml
disabled='hints.disable_groups=["production","race","plans","previews"]'
for seed in {2000..2002}; do
    ./alphaarena train "$cfg" --resume "$out/plain-$seed" --run-dir "$out/long-$seed" \
        --set train.seed="$seed" --set train.device=cpu --set train.actor_device=cpu \
        --set train.learner_threads=6 --set train.actor_threads=1 \
        --set model.d_model=32 --set model.n_layers=1 --set model.n_heads=2 \
        --set model.head_hidden=64 --set train.time_limit_minutes=85 \
        --set train.total_env_steps=10881792 --set eval.background=false \
        --set train.checkpoint_every=10 --set "$disabled"
done
for seats in 3 4; do
    for name in full-reference full-micro-{2000..2002} long-{2000..2002}; do
        flags=()
        case $name in
            full-reference) player=reference ;;
            full-micro-*) player="$micro/${name#full-micro-}/checkpoints/latest.aa" ;;
            long-*) player="$out/$name/checkpoints/latest.aa"; flags=(--set "$disabled") ;;
        esac
        file="$out/$name-$seats"
        ./alphaarena eval "$cfg" --set seeds.eval_start=86000 --set seeds.eval_count=1200 \
            --seeds 1200 --player "$player" --opponent reference --set settings.eval.players="$seats" \
            --record-actions --json "$file.json" --device cpu --quiet "${flags[@]}"
        python3 -m benchmarks.audit "$file.json" --replay "$cfg" > "$file.checked"
    done
    python3 -m benchmarks.scaling.compare --control "$out/full-micro-"{2000..2002}"-$seats.json" \
        --candidate "$out/long-"{2000..2002}"-$seats.json" --factor hints --looks 2 > "$out/long-$seats-summary.json"
done
