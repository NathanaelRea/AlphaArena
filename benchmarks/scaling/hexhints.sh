#!/usr/bin/env bash
# Remove individual public hint groups from archived Hextrade policies.
set -euo pipefail
dir=${1:?directory containing micro-SEED-SEATS.json reference evaluations}
for name in production race plans previews all; do
    groups="[\"$name\"]"
    if [ "$name" = all ]; then groups='["production","race","plans","previews"]'; fi
    for seats in 3 4; do
        controls=()
        trials=()
        for seed in 2000 2001 2002; do
            base="$dir/micro-$seed-$seats.json"
            target="$dir/drop-$name-$seed-$seats.json"
            player=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["checkpoint"])' "$base")
            if [ ! -s "$target" ]; then
                ./alphaarena eval configs/hextrade.toml --player "$player" --opponent reference \
                    --set seeds.eval_start=76000 --set seeds.eval_count=1200 --seeds 1200 \
                    --set settings.eval.players="$seats" --set "hints.disable_groups=$groups" \
                    --device cpu --record-actions --json "$target.partial" --quiet
                mv "$target.partial" "$target"
            fi
            python3 - "$target" "$groups" <<'PY'
import json,sys
row=json.load(open(sys.argv[1]))
if sorted(row["assistance"]["hints"]["disabled"])!=sorted(json.loads(sys.argv[2])):
    raise ValueError("inconsistent disabled groups")
PY
            python3 -m benchmarks.audit "$target" --replay configs/hextrade.toml > "$target.checked"
            controls+=("$base")
            trials+=("$target")
        done
        python3 -m benchmarks.scaling.compare --control "${controls[@]}" \
            --candidate "${trials[@]}" --factor eval-hints --looks 12 > "$dir/drop-$name-$seats-summary.json"
    done
done
