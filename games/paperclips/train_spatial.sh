#!/usr/bin/env bash
# Run after train.sh or train_elite.sh. Add demonstrations with individual ship simulation.
set -euo pipefail
dir=${1:-runs/paperclips/models}
config="$dir/spatial.toml"
case ${2:-standard} in
  standard) data=("$dir"/{reference,improved,refined}.jsonl); student=refined ;;
  elite) data=("$dir"/{elite,corrected,robust}.jsonl); student=robust ;;
  *) echo "Expected standard or elite" >&2; exit 2 ;;
esac
sed 's/combat = "aggregate"/combat = "spatial"/g' configs/paperclips.toml > "$config"
./alphaarena teacher-collect "$config" --teacher reference --games 24 --set seeds.train_start=101000 --out "$dir/ships.jsonl"
./alphaarena teacher-check "$config" --data "$dir/ships.jsonl"
./alphaarena teacher-collect "$config" --teacher reference --student "forest:$dir/$student.json" \
    --games 24 --budget 20000 --select uniform --set seeds.train_start=101500 --out "$dir/corrections.jsonl"
./alphaarena teacher-check "$config" --data "$dir/corrections.jsonl"
uv run games/paperclips/fit_forest.py "${data[@]}" "$dir"/{ships,corrections}.jsonl --trees 25 --out "$dir/mixed.json"
uv run python benchmarks/paperclips.py --seeds held-out --games 16 --settings combat=spatial \
  --player "mixed=forest:$dir/mixed.json" --out-md "$dir/mixed-validation.md"
if [[ ${2:-standard} == elite ]]; then
  uv run games/paperclips/fit_forest.py "${data[@]}" "$dir"/{mistakes,ships,corrections}.jsonl \
    --trees 48 --phase-split --out "$dir/adaptive.json"
  uv run python benchmarks/paperclips.py --config configs/paperclips_elite.toml \
    --seeds held-out --games 16 --settings combat=spatial --player "adaptive=forest:$dir/adaptive.json" \
    --out-md "$dir/adaptive-validation.md" --out-json "$dir/adaptive-validation.json"
fi
