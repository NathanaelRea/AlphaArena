#!/usr/bin/env bash
# Run from the repository root. Keep demonstrations outside the checkpoint directory.
# Set DEVICE=cpu or DEVICE=gpu to override automatic GPU detection.
set -euo pipefail
root=${1:-runs/factory-long}
mkdir -p "$root"
config=configs/idle_factory.toml
DEVICE=${DEVICE:-auto}
device_flags=()
if [[ $DEVICE == auto ]]; then
  gpu_probe=$(uv run alphaarena check-gpu --quick 2>/dev/null || true)
  if [[ $gpu_probe == *'"ok":true'* ]]; then
    DEVICE=gpu
  else
    DEVICE=cpu
  fi
fi
if [[ $DEVICE != cpu ]]; then
  device_flags=(--set "train.device=$DEVICE")
fi
settings=()
for split in train eval; do
  settings+=(--set "settings.$split.seconds=1800" --set "settings.$split.quota=1500000000")
done
uv run alphaarena teacher-collect "$config" "${settings[@]}" --teacher reference \
  --games 32 --out "$root/reference.jsonl"
uv run alphaarena train "$config" "${settings[@]}" "${device_flags[@]}" --run-dir "$root/model" \
  --set "distill.data=[\"$root/reference.jsonl\"]" --set distill.weight=1.0 \
  --set distill.decay_updates=80 --set train.total_updates=100
uv run alphaarena eval "$config" "${settings[@]}" --player "$root/model" --json "$root/validation.json"
