#!/usr/bin/env bash
# Compare the frozen agent's dependence on two public feature groups by difficulty.
set -euo pipefail
model=${1:?checkpoint}
out=${2:?fresh output directory}
shift 2
if [ "$#" = 0 ];then set -- 0 1 2 3 4 5;fi
for level in "$@"; do
    mkdir -p "$out"
    mkdir "$out/$level"
    for label in reference full threat previews both;do
        player=$model
        case $label in
            reference) player=reference; groups='[]' ;;
            full) groups='[]' ;;
            both) groups='["threat","previews"]' ;;
            *) groups="[\"$label\"]" ;;
        esac
        file="$out/$level/$label"
        ./alphaarena eval configs/deckbuilder.toml --set seeds.eval_start=82000 \
            --set seeds.eval_count=1000 --seeds 1000 --player "$player" --device cpu \
            --settings ascension="$level" --set "hints.disable_groups=$groups" \
            --record-actions --json "$file.json" --quiet
        python3 -m benchmarks.audit "$file.json" --replay configs/deckbuilder.toml --allow-cutoffs > "$file.checked"
    done
done
