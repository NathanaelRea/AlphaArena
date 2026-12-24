#!/usr/bin/env bash
# Query the evolved teacher on states visited by the cloned transformer.
# Set DEVICE=cpu or DEVICE=gpu to override automatic GPU detection.
set -euo pipefail
dir=${1:-runs/paperclips/final}
config=configs/paperclips_elite.toml
DEVICE=${DEVICE:-auto}
device_flags=()
gpu_probe=""
if [[ $DEVICE == auto ]]; then
  gpu_probe=$(./alphaarena check-gpu --quick 2>/dev/null || true)
  if [[ $gpu_probe == *'"ok":true'* ]]; then
    DEVICE=gpu
  else
    DEVICE=cpu
  fi
elif [[ $DEVICE != cpu ]]; then
  gpu_probe=$(./alphaarena check-gpu --quick --device "$DEVICE" 2>/dev/null || true)
fi
if [[ $DEVICE != cpu ]]; then
  device_flags=(--set "train.device=$DEVICE")
  if [[ $gpu_probe == *'"bf16_supported":true'* ]]; then
    device_flags+=(--set model.bf16=true)
  fi
fi
./alphaarena teacher-collect "$config" --teacher reference --student "$dir/transformer" \
  --set seeds.train_start=114000 --games 16 --budget 24000 --select mistakes --out "$dir/neural-mistakes.jsonl"
./alphaarena teacher-check "$config" --data "$dir/neural-mistakes.jsonl"
./alphaarena clone "$config" "${device_flags[@]}" --checkpoint "$dir/transformer/checkpoints/latest.aa" \
  --data "$dir/elite.jsonl" --data "$dir/neural-mistakes.jsonl" --epochs 12 \
  --set distill.pretrain_lr=0.0001 --run-dir "$dir/retrained"

# A second pass targets the later states unlocked by the first pass.
./alphaarena teacher-collect "$config" --teacher reference --student "$dir/retrained" \
  --set seeds.train_start=115000 --games 32 --budget 32000 --select uniform --out "$dir/neural-late.jsonl"
./alphaarena teacher-check "$config" --data "$dir/neural-late.jsonl"
./alphaarena clone "$config" "${device_flags[@]}" --checkpoint "$dir/retrained/checkpoints/latest.aa" \
  --data "$dir/elite.jsonl" --data "$dir/neural-mistakes.jsonl" --data "$dir/neural-late.jsonl" \
  --epochs 12 --set distill.pretrain_lr=0.0001 --run-dir "$dir/recovery"
