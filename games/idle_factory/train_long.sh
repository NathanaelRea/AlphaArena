#!/usr/bin/env bash
# Run from the repository root. Keep demonstrations outside the checkpoint directory.
set -euo pipefail
root=${1:-runs/factory-long}
mkdir -p "$root"
config=configs/idle_factory.toml
settings=()
for split in train eval; do
  settings+=(--set "settings.$split.seconds=1800" --set "settings.$split.quota=1500000000")
done
uv run alphaarena teacher-collect "$config" "${settings[@]}" --teacher reference \
  --games 32 --out "$root/reference.jsonl"
uv run alphaarena train "$config" "${settings[@]}" --run-dir "$root/model" \
  --set "distill.data=[\"$root/reference.jsonl\"]" --set distill.weight=1.0 \
  --set distill.decay_updates=80 --set train.total_updates=100
uv run alphaarena eval "$config" "${settings[@]}" --player "$root/model" --json "$root/validation.json"
