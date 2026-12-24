#!/usr/bin/env bash
# Run from the repository root. Both initial models see identical records.
# Set DEVICE=cpu or DEVICE=gpu to override automatic GPU detection.
set -euo pipefail
dir=${1:-runs/paperclips/models}
config=configs/paperclips.toml
mkdir -p "$dir"
DEVICE=${DEVICE:-auto}
device_flags=()
if [[ $DEVICE == auto ]]; then
  gpu_probe=$(./alphaarena check-gpu --quick 2>/dev/null || true)
  if [[ $gpu_probe == *'"ok":true'* ]]; then
    DEVICE=gpu
  else
    DEVICE=cpu
  fi
fi
if [[ $DEVICE != cpu ]]; then
  device_flags=(--set "train.device=$DEVICE")
fi
uv run alphaarena teacher-collect "$config" --teacher reference --games 32 --out "$dir/reference.jsonl"
./alphaarena teacher-check "$config" --data "$dir/reference.jsonl"
uv run games/paperclips/fit_forest.py "$dir/reference.jsonl" --trees 25 --out "$dir/forest.json"
./alphaarena clone "$config" "${device_flags[@]}" --data "$dir/reference.jsonl" --run-dir "$dir/clone" --epochs 80
# Query the teacher on states reached by sampling forest votes. Each round
# starts from fresh training seeds and keeps all of the prior examples.
data=("$dir/reference.jsonl")
student=forest
offset=100000
for model in improved refined; do
  labels="$dir/$model.jsonl"
  ./alphaarena teacher-collect "$config" --teacher reference --student "forest:$dir/$student.json" \
    --set "seeds.train_start=$offset" --games 32 --budget 24000 --select uniform --out "$labels"
  ./alphaarena teacher-check "$config" --data "$labels"
  data+=("$labels")
  uv run games/paperclips/fit_forest.py "${data[@]}" --trees 25 --out "$dir/$model.json"
  student=$model
  offset=$((offset + 500))
done
uv run python benchmarks/paperclips.py --seeds held-out --player reference \
  --player "forest=forest:$dir/forest.json" --player "clone=$dir/clone" \
  --player "refined=forest:$dir/refined.json" \
  --out-json "$dir/validation.json" --out-md "$dir/validation.md"
