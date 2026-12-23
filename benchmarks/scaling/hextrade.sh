#!/usr/bin/env bash
# Compare neighbors at about 4.1M decisions, then isolate public hint dependence.
set -euo pipefail
out=${1:?new output directory}
micro=${2:?path to the three micro runs named 2000, 2001 and 2002}
peer=${3:?path to independent Hextrade opponent D}
mkdir "$out"
config=configs/hextrade.toml
disabled='hints.disable_groups=["production","race","plans","previews"]'
for seed in 2000 2001 2002; do
    for arm in compact plain; do
        settings=(--set model.d_model=48 --set model.n_layers=2 --set model.head_hidden=96
            --set train.learner_threads=2 --set train.time_limit_minutes=135)
        if [ "$arm" = plain ]; then
            settings=(--set model.d_model=32 --set model.n_layers=1 --set model.head_hidden=64
                --set train.learner_threads=6 --set train.time_limit_minutes=100 --set "$disabled")
        fi
        ./alphaarena train "$config" --run-dir "$out/$arm-$seed" --set train.seed="$seed" \
            --set train.device=cpu --set train.actor_device=cpu --set train.actor_threads=1 \
            --set model.n_heads=2 --set train.total_env_steps=4096000 --set eval.background=false \
            --set train.checkpoint_every=10 "${settings[@]}"
    done
done

for seats in 3 4; do
    for prefix in '' peer-; do
        start=76000
        opponent=reference
        players=(reference micro-{2000..2002} compact-{2000..2002})
        if [ -n "$prefix" ]; then
            start=78000
            opponent="$peer/checkpoints/latest.aa"
        else
            players+=(plain-{2000..2002})
        fi
        for name in "${players[@]}"; do
            flags=()
            case $name in
                reference) player=reference ;;
                micro-*) player="$micro/${name#micro-}/checkpoints/v000080.aa" ;;
                compact-*) player="$out/$name/checkpoints/latest.aa" ;;
                plain-*) player="$out/$name/checkpoints/latest.aa";flags=(--set "$disabled") ;;
            esac
            file="$out/$prefix$name-$seats"
            ./alphaarena eval "$config" --set seeds.eval_start="$start" --set seeds.eval_count=1200 \
                --seeds 1200 --player "$player" --opponent "$opponent" --set settings.eval.players="$seats" \
                --record-actions --json "$file.json" --device cpu --quiet "${flags[@]}"
            python3 -m benchmarks.audit "$file.json" --replay "$config" > "$file.checked"
        done
        python3 -m benchmarks.scaling.compare --control "$out/${prefix}micro-"{2000..2002}"-$seats.json" \
            --candidate "$out/${prefix}compact-"{2000..2002}"-$seats.json" --looks 4 > "$out/${prefix}size-$seats-summary.json"
    done
    python3 -m benchmarks.scaling.compare --control "$out/micro-"{2000..2002}"-$seats.json" \
        --candidate "$out/plain-"{2000..2002}"-$seats.json" --factor hints --looks 12 > "$out/plain-$seats-summary.json"
done
bash benchmarks/scaling/hexhints.sh "$out"
