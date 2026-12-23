#!/usr/bin/env bash
# Frozen-policy panel. Use deckvariant.sh to build each alternative first.
set -euo pipefail
out=${1:?output directory}
player=${2:?reference or checkpoint}
mkdir -p "$out"
variants=(original sidestep recall both cap)
start=87000
games=2000
case ${3:-screen} in
    screen) ;;
    confirm) start=60000; games=4000; variants=(original cap) ;;
    *) echo "expected screen or confirm" >&2; exit 2 ;;
esac
for variant in "${variants[@]}"; do
    case $variant in
        cap) cfg=target/turn-cap/deckbuilder.toml ;;
        original) cfg=configs/deckbuilder.toml ;;
        both) cfg=target/exhaust-sidestep-exhaust-recall/deckbuilder.toml ;;
        *) cfg=target/exhaust-$variant/deckbuilder.toml ;;
    esac
    for level in 0 5; do
        file="$out/$variant-$level"
        ./alphaarena eval "$cfg" --player "$player" --seeds "$games" \
            --set seeds.eval_start="$start" --set seeds.eval_count="$games" --device cpu \
            --settings ascension="$level" --record-actions --json "$file.json" --quiet
        python3 -m benchmarks.audit "$file.json" --replay "$cfg" --allow-cutoffs > "$file.checked"
    done
done
if [[ ${3:-screen} == confirm ]]; then
    for level in 0 5; do
        python3 -m benchmarks.audit.compare "$out/original-$level.json" "$out/cap-$level.json" \
            --cutoff-replay configs/deckbuilder.toml target/turn-cap/deckbuilder.toml > "$out/changes-$level.json"
    done
fi
