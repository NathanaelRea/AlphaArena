#!/usr/bin/env bash
# Fixed opponent panels with reproducible native action traces.
set -euo pipefail
if [[ $# != 5 && ( $# != 6 || $6 != --common ) ]]; then
    echo "usage: $0 A B C D OUTPUT_DIR [--common]" >&2
    exit 2
fi
mkdir "$5"
for seats in 3 4; do
    for label in D reference A B C; do
        start=8400
        other="$4/checkpoints/latest.aa"
        case $label in
            A) player="$1/checkpoints/latest.aa" ;;
            B) player="$2/checkpoints/latest.aa" ;;
            C) player="$3/checkpoints/latest.aa" ;;
            D) player="$other"; other=reference; start=5000 ;;
            reference) player=reference ;;
        esac
        # For the scarcity follow-up, use the same boards for every table,
        # including D against copies of itself as a seat-rotation control.
        if [[ ${6:-} == --common ]]; then
            start=72000
            other="$4/checkpoints/latest.aa"
        fi
        file="$5/$label-$seats"
        ./alphaarena eval configs/hextrade.toml --player "$player" --opponent "$other" \
            --seeds 1200 --set settings.eval.players="$seats" --set seeds.eval_start="$start" \
            --set seeds.eval_count=1200 --record-actions --json "$file.json"
        python3 -m benchmarks.audit "$file.json" --replay configs/hextrade.toml > "$file.checked"
    done
    python3 -m benchmarks.audit.replicas "$5/reference-$seats.json" "$5/A-$seats.json" \
        "$5/B-$seats.json" "$5/C-$seats.json" --looks 2 >"$5/summary-$seats.json"
done
