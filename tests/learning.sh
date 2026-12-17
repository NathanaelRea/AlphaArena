#!/usr/bin/env bash
# Exercise a full PPO training run on disjoint training and validation seeds.
set -euo pipefail
dir=$(mktemp -d)
trap 'rm -rf -- "$dir"' EXIT
cfg=configs/toy.toml
./alphaarena train "$cfg" --run-dir "$dir/run" --set train.total_updates=20 --set train.time_limit_minutes=0
./alphaarena eval "$cfg" --player "$dir/run" --json "$dir/learned.json" --quiet
./alphaarena eval "$cfg" --player random --json "$dir/random.json" --quiet
jq -se '
  "After \(.[0].version) updates, learned policy won \(.[0].wins)/\(.[0].games) and random won \(.[1].wins)/\(.[1].games)",
  (all(.[]; .games == 200 and .errors == 0) and .[0].version == 20 and .[0].score > .[1].score + 0.2)
' "$dir/learned.json" "$dir/random.json"
