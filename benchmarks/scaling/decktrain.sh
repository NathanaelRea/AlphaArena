#!/usr/bin/env bash
# Four training seeds per screening arm and sixteen new pairs for the learning rate check.
set -euo pipefail
out=${1:?supply an experiment directory}
seed=${2:?training seed 3000 to 3019}
[[ $seed =~ ^30[01][0-9]$ ]] || exit 2
start=$((1000000+(seed-3000)*1000000))
cfg=configs/deckbuilder.toml
arms=(full plain)
if ((seed % 2)); then arms=(plain full);fi
width=32
depth=1
minutes=25
eval_start=85000
if ((seed > 3003)); then
    [[ ${3:-} == confirm ]] || exit 2
    eval_start=74000
fi
case ${3:-hints} in
    hints) ;;
    confirm)
        ((seed > 3003)) || exit 2
        arms=(full slow)
        if ((seed % 2)); then arms=(slow full); fi
        ;;
    cap) arms=(cap); cfg=target/turn-cap/deckbuilder.toml ;;
    rate) arms=(slow) ;;
    rate-size) arms=(slowcompact); width=48; depth=2; minutes=45 ;;
    exhaust) arms=(exhaust); cfg=target/exhaust-sidestep/deckbuilder.toml ;;
    both) arms=(both); cfg=target/exhaust-sidestep-exhaust-recall/deckbuilder.toml ;;
    recall) arms=(recall); cfg=target/exhaust-recall/deckbuilder.toml ;;
    size) arms=(compact); width=48; depth=2; minutes=45 ;;
    *) echo "expected confirm, hints, size, cap, exhaust, recall, both, rate or rate-size" >&2; exit 2 ;;
esac
for arm in "${arms[@]}"; do
    folder="$out/$arm-$seed"
    lr=0.001
    if [[ $arm == slow* ]]; then lr=0.0003; fi
    groups='[]'
    if [ "$arm" = plain ]; then groups='["threat","previews"]';fi
    ./alphaarena train "$cfg" --run-dir "$folder" --set seeds.train_start="$start" \
        --set train.seed="$seed" --set train.device=cpu --set train.actor_device=cpu \
        --set train.learner_threads=2 --set train.actor_threads=1 --set train.n_actors=1 \
        --set train.envs_per_actor=64 --set train.steps_per_update=4096 --set train.minibatch=1024 \
        --set train.lr="$lr" --set train.ema_decay=0.95 --set eval.background=false \
        --set train.total_env_steps=2048000 --set train.time_limit_minutes="$minutes" \
        --set model.d_model="$width" --set model.n_layers="$depth" --set model.n_heads=2 \
        --set model.head_hidden="$((width*2))" --set "hints.disable_groups=$groups"
    for level in 0 5; do
        file="$out/$arm-$seed-$level"
        ./alphaarena eval "$cfg" --player "$folder/checkpoints/latest.aa" --seeds 1000 \
            --set seeds.eval_start="$eval_start" --set seeds.eval_count=1000 --device cpu \
            --settings ascension="$level" --set "hints.disable_groups=$groups" \
            --record-actions --json "$file.json" --quiet
        python3 -m benchmarks.audit "$file.json" --replay "$cfg" --allow-cutoffs > "$file.checked"
    done
done
