#!/usr/bin/env bash
# From the root after building AlphaArena. Pass a fresh output directory.
set -euo pipefail
dir=${1:-runs/paperclips/final}
stage=${2:-all}
config=configs/paperclips_elite.toml
case $stage in
  all|collect|forest|specialist|neural|validate) ;;
  *) echo "Expected all, collect, forest, specialist, neural, or validate" >&2; exit 2 ;;
esac
mkdir -p "$dir"
if [[ $stage == all || $stage == collect ]]; then
  cargo build --release -p aa-paperclips --lib --example elite
  ./alphaarena teacher-collect "$config" --teacher reference --games 96 --out "$dir/routes.jsonl"
  target/release/examples/elite "$dir/routes.jsonl" 32 > "$dir/elite.jsonl"
  ./alphaarena teacher-check "$config" --data "$dir/elite.jsonl"
fi
if [[ $stage == all || $stage == forest ]]; then
  data=("$dir/elite.jsonl")
  uv run games/paperclips/fit_forest.py "${data[@]}" --trees 32 --out "$dir/elite.json"
  student=elite
  offset=110000
  for model in corrected robust; do
    ./alphaarena teacher-collect "$config" --teacher reference --student "forest:$dir/$student.json" \
      --set "seeds.train_start=$offset" --games 48 --budget 48000 --select uniform --out "$dir/$model.jsonl"
    ./alphaarena teacher-check "$config" --data "$dir/$model.jsonl"
    data+=("$dir/$model.jsonl")
    uv run games/paperclips/fit_forest.py "${data[@]}" --trees 32 --out "$dir/$model.json"
    student=$model
    offset=$((offset+1000))
  done
fi
if [[ $stage == all || $stage == specialist ]]; then
  ./alphaarena teacher-collect "$config" --teacher reference --student "forest:$dir/robust.json" \
    --set seeds.train_start=112000 --games 96 --budget 80000 --select mistakes --out "$dir/mistakes.jsonl"
  ./alphaarena teacher-check "$config" --data "$dir/mistakes.jsonl"
  uv run games/paperclips/fit_forest.py "$dir"/{elite,corrected,robust,mistakes}.jsonl \
    --trees 48 --phase-split --out "$dir/specialist.json"
fi
if [[ $stage == all || $stage == neural ]]; then
  ./alphaarena clone "$config" --data "$dir/elite.jsonl" --run-dir "$dir/transformer" --epochs 40
  ./alphaarena train "$config" --resume "$dir/transformer" --run-dir "$dir/ppo" \
    --set "distill.data=[\"$dir/elite.jsonl\"]" --set distill.weight=0.6 --set distill.weight_final=0.15 \
    --set distill.decay_updates=128 --set train.lr=0.00005 --set train.entropy_coef=0.002
fi
if [[ $stage == all || $stage == validate ]]; then
  uv run python benchmarks/paperclips.py --config "$config" --player reference \
    --player "elite=forest:$dir/elite.json" --player "corrected=forest:$dir/corrected.json" \
    --player "robust=forest:$dir/robust.json" --player "specialist=forest:$dir/specialist.json" \
    --player "transformer=$dir/transformer" --player "ppo=$dir/ppo" \
    --seeds held-out --games 32 --out-json "$dir/validation.json" --out-md "$dir/validation.md"
fi
