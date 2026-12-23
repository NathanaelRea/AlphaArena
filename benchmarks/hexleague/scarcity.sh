#!/usr/bin/env bash
# Run A, B, C, D and the ordinary bot against scarcity-aware opponents.
set -euo pipefail
out=${1:?new output directory}
[[ $# == 5 ]] || { echo "expected output folder and four run directories" >&2; exit 2; }
shift
mkdir "$out"
cfg="$out/scarcity.toml"
cargo build --locked --release -p aa-hextrade --example scarcity
sed -e 's/^kind = "capi"/kind = "pipe"/' \
    -e 's|^library = .*|command = ["target/release/examples/scarcity", "--stdio"]|' \
    configs/hextrade.toml > "$cfg"
players=(reference "$@")
play_tables() {
    local cfg=$1 dir=$2 seats i player file
    for seats in 3 4; do
        for i in "${!players[@]}"; do
            player=${players[i]}
            if ((i)); then player="$player/checkpoints/latest.aa"; fi
            file="$dir/$seats-$i"
            ./alphaarena eval "$cfg" --player "$player" --opponent reference --seeds 1200 \
                --set seeds.eval_start=72000 --set seeds.eval_count=1200 --set settings.eval.players="$seats" \
                --device cpu --quiet --record-actions --json "$file.json"
            jq -e 'all(.games_detail[]; .seat == (.seed % .players) and .opponent == "reference")' "$file.json" >/dev/null
            python3 -m benchmarks.audit "$file.json" --replay "$cfg" > "$file.checked"
        done
        python3 -m benchmarks.audit.replicas "$dir/$seats-0.json" "$dir/$seats-"{1,2,3}.json \
            --looks 2 > "$dir/$seats-summary.json"
    done
}
play_tables "$cfg" "$out"
mkdir "$out/ordinary"
play_tables configs/hextrade.toml "$out/ordinary"
python3 -m benchmarks.hexleague.styles "$out" > "$out/style-changes.json"
