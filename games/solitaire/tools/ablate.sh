#!/usr/bin/env bash
# Run one controlled continuation from the repository root.
# Usage: bash games/solitaire/tools/ablate.sh CHECKPOINT.pt NEW_DIRECTORY ARM
set -euo pipefail
checkpoint=${1:?provide the starting checkpoint file}
out=${2:?provide a fresh output directory}
arm=${3:?choose control, stock, history, public, win, potential, proof, entropy or combined}
config=configs/solitaire.toml
updates=${UPDATES:-120}
games=${GAMES:-2000}
first=${FIRST_SEED:-70000}
case "$arm" in
    control|stock|history|public|win|potential|proof|entropy|combined) ;;
    *) echo "Unknown arm $arm" >&2; exit 2 ;;
esac
mkdir -p "$(dirname "$out")"
mkdir "$out"
# Give all arms the same starting optimizer state, even when new inputs change tensor shapes.
version=$(uv run python - "$checkpoint" "$out/start.pt" <<'PY'
import sys
import torch
from alphaarena.model.checkpoint import read_checkpoint

checkpoint = read_checkpoint(sys.argv[1])
checkpoint["extra"].pop("optimizer", None)
torch.save(checkpoint, sys.argv[2])
print(checkpoint["extra"]["version"])
PY
)
end=$((version + updates))
shared=()
train=()
case "$arm" in
    stock) shared+=(--set 'hints.disable_groups=["history"]') ;;
    history) shared+=(--set 'hints.disable_groups=["stock_access"]') ;;
    public|combined) shared+=(--set 'hints.disable_groups=[]') ;;
esac
case "$arm" in
    history|public|combined) shared+=(--set settings.train.memory=1 --set settings.eval.memory=1) ;;
esac
case "$arm" in
    win|proof) train+=(--set train.gamma=1 --set 'reward.shaping=[]') ;;
    potential|combined)
        train+=(--set train.gamma=1 --set 'reward.shaping=[{"field":"table.face_down","weight":-0.005,"kind":"delta"}]') ;;
esac
case "$arm" in
    proof|combined) train+=(--set settings.train.dead_position_detection=1) ;;
esac
case "$arm" in
    entropy|combined)
        train+=(--set train.entropy_coef=0.02 --set train.entropy_coef_final=0.005
                --set train.entropy_decay_start=$((version + 1)) --set train.entropy_decay_end="$end") ;;
esac
uv run alphaarena train "$config" --resume "$out/start.pt" --run-dir "$out" \
    --set settings.train.draw=3 --set settings.eval.draw=3 --set train.n_actors=2 --set train.envs_per_actor=128 \
    --set train.total_updates="$end" --set train.checkpoint_every=60 --set eval.background=false \
    --set model.bf16=true "${shared[@]}" "${train[@]}"
uv run python - "$out/summary.json" "$end" <<'PY'
import json, sys
with open(sys.argv[1]) as f:
    summary = json.load(f)
if summary["version"] != int(sys.argv[2]) or summary["stop_reason"] != "total_updates":
    raise SystemExit("Incomplete continuation. Refusing to compare unequal budgets.")
PY
for draw in 3 1; do
    uv run alphaarena eval "$config" --player "$out" --settings draw="$draw" --set seeds.eval_start="$first" \
        --seeds "$games" --csv "$out/$draw.csv" --envs 256 --quiet "${shared[@]}"
done
