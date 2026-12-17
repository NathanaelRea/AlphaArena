#!/usr/bin/env bash
# Check that changing batch parallelism preserves seeded results.
set -euo pipefail
dir=$(mktemp -d)
trap 'rm -rf -- "$dir"' EXIT
for game in deckbuilder solitaire hextrade; do
    count=--seeds
    if [[ "$game" == hextrade ]]; then count=--games; fi
    for threads in 1 2; do
        "target/release/$game-balance" "$count" 96 --threads "$threads" --json |
            jq -e 'map(del(.steps_per_s)) | select(length > 0 and all(.[]; .games == 96))' >"$dir/rows-$threads"
    done
    cmp "$dir/rows-1" "$dir/rows-2"
    "target/release/$game-bench" --envs 96 --threads 2 --seconds 0.05 --policy reference
done
for envs in 1 3; do
    target/release/solitaire-search-report reference --games 4 --envs "$envs" --stride 100 \
        --worlds 1 --holdout-worlds 1 --details "$dir/$envs.jsonl" >"$dir/$envs.json"
done
cmp "$dir/1.jsonl" "$dir/3.jsonl"
cmp "$dir/1.json" "$dir/3.json"
echo 'Game tool checks passed'
