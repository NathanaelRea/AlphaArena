#!/usr/bin/env bash
# Black-box checks of the compiled binary, including child processes.
set -euo pipefail
dir=$(mktemp -d)
trap 'rm -rf -- "$dir"' EXIT
toy=configs/toy.toml
mp=configs/toy_mp.toml
for cmd in schema check check-determinism bench serve check-gpu train actor eval compare sweep league plateau report trial checkpoint; do
    ./alphaarena "$cmd" --help | grep -q usage
done
if ./alphaarena schema "$toy" --set train.unknown=3 2>/dev/null; then exit 1; fi
if ./alphaarena train "$toy" --set train.gamma=1.1 --run-dir "$dir/bad" 2>/dev/null; then exit 1; fi
if ./alphaarena serve "$toy" 2>/dev/null; then exit 1; fi
if ./alphaarena eval "$toy" --seeds test --player random --set seeds.test_start=100000 2>/dev/null; then exit 1; fi
./alphaarena schema "$toy" --json - | jq -e '.game == "toy_duel" and (.hash | length) == 64' >/dev/null
./alphaarena check-determinism "$mp" --games 4 --snapshot-tests 4 --json - | jq -e '.ok' >/dev/null
./alphaarena bench "$toy" --hints --envs 2 --seconds 0.05 --json - | jq -e '.steps_per_second > 0' >/dev/null

small=(--set train.steps_per_update=32 --set train.minibatch=16 --set train.epochs=1 --set train.checkpoint_every=1)
./alphaarena train "$toy" --run-dir "$dir/run" "${small[@]}" --set train.total_updates=2 --set eval.games=4 --set eval.every=1
test -s "$dir/run/checkpoints/v000001.aa"
test -s "$dir/run/best/best.aa"
test -z "$(find "$dir/run" -name '*.tmp' -print -quit)"
jq -e '.errors == 0 and .scalars.turns > 0' "$dir/run/eval.jsonl" >/dev/null
./alphaarena train "$toy" --resume "$dir/run" "${small[@]}" --set train.total_updates=3 --set eval.background=false
jq -se 'map(.version) == [1,2,3] and all(.[]; .fresh_steps >= 32 and .skipped == 0 and .grad_norm > 0) and .[2].seed_range[0] >= .[1].next_seed' "$dir/run/metrics.jsonl" >/dev/null
jq -e '(.sessions | length) == 2 and .sessions[1].resumed_from != ""' "$dir/run/run.json" >/dev/null
test "$(./alphaarena checkpoint "$toy" --checkpoint "$dir/run" --reset-optimizer --out "$dir/start.aa")" = 3
./alphaarena eval "$toy" --player "$dir/start.aa" --seeds 6 --csv "$dir/eval.csv" --json "$dir/eval.json"
jq -e '.games == 6 and .errors == 0 and .scalars.turns > 0' "$dir/eval.json" >/dev/null
./alphaarena compare "$toy" --a "$dir/run" --b random --seeds 6 --out "$dir/comparison"
jq -e '.result.n == 6' "$dir/comparison/summary.json" >/dev/null
./alphaarena compare "$toy" --a "$dir/eval.csv" --b random --seeds 6 --envs 1 --out "$dir/recorded"
cmp "$dir/comparison/b.csv" "$dir/recorded/b.csv"
jq -e '.result.n == 6 and .summary_b.mean_steps > 0' "$dir/recorded/summary.json" >/dev/null
./alphaarena plateau "$dir/run" --json "$dir/plateau.json"
./alphaarena report "$toy" --checkpoint "$dir/run" --games 2 --top 2 --out "$dir/report"
test -s "$dir/report/decisions.jsonl"
./alphaarena trial "$toy" --checkpoint "$dir/run" --updates 1 --set hints.lookahead.enabled=true --name tiny \
    --set-both train.steps_per_update=16 --set-both sprt.max_games=4 --set-both sprt.batch=4 \
    --set-both "loop.log=$dir/hints.jsonl" --out "$dir/trial"
jq -e '.version_target == 4 and .status == "decided" and .comparison.result.n == 4' "$dir/trial/trial.json" >/dev/null
jq -e 'type == "object"' "$dir/hints.jsonl" >/dev/null
./alphaarena sweep "$toy" "${small[@]}" --set sweep.updates=1 --set sweep.eval_games=3 --trials 2 --parallel 2 --out "$dir/sweep"
./alphaarena schema "$dir/sweep/best.toml" --json - | jq -e '.game == "toy_duel"' >/dev/null

seats=("${small[@]}" --set train.n_actors=1 --set eval.background=false --set selfplay.snapshot_every=1 --set selfplay.pool_size=2 --set hints.lookahead.enabled=true)
./alphaarena train "$mp" --run-dir "$dir/mp" "${seats[@]}" --set train.total_updates=2
./alphaarena train "$mp" --resume "$dir/mp" --run-dir "$dir/branch" "${seats[@]}" --set train.total_updates=3
jq -e '.pool == [2,3] and .errors == 0 and .hints.decisions > 0' "$dir/branch/metrics.jsonl" >/dev/null
cmp "$dir/mp/pool/v000002.aa" "$dir/branch/pool/v000002.aa"
./alphaarena league "$mp" --players "$dir/branch" random reference --games 3 --bootstrap 2 --out "$dir/league" --set hints.lookahead.enabled=true
test -s "$dir/league/ratings.csv"
test -s "$dir/league/pairwise.csv"
test -s "$dir/league/games.csv"
for width in 1 3; do
    for game in toy toy_mp; do
        ./alphaarena league "configs/$game.toml" --players random reference --games 10 --bootstrap 2 \
            --envs "$width" --out "$dir/$game-league-$width" >/dev/null
    done
done
for game in toy toy_mp; do
    for table in games ratings pairwise; do
        cmp "$dir/$game-league-1/$table.csv" "$dir/$game-league-3/$table.csv"
    done
done

# Send SIGINT while the learner is active. Its latest checkpoint must be resumable.
./alphaarena train "$toy" --run-dir "$dir/interrupt" "${small[@]}" \
    --set eval.background=false --set train.time_limit_minutes=0.2 >"$dir/train.log" &
learner=$!
for ((i=0; i<200; ++i)); do
    if [[ -s "$dir/interrupt/metrics.jsonl" ]]; then break; fi
    sleep 0.05
done
kill -INT "$learner"
wait "$learner"
jq -e '.stop_reason == "signal" and .version > 0' "$dir/interrupt/summary.json" >/dev/null
./alphaarena checkpoint "$toy" --checkpoint "$dir/interrupt" >/dev/null

# Compare the original-source table with the first line of every adapted file.
awk -F'`' '/^\| `[^:]+` \| `[^:]+\.mojo` \|/ {print $2, $4}' NOTICE.md | sort >"$dir/notice"
test -s "$dir/notice"
while read -r original relative; do
    test -f "third_party/alphadefect/$original"
    expected="# Adapted from AlphaDefect (https://github.com/hmty-CHEN/AlphaDefect-Public, MIT, (c) 2026 Qiyue Chen), $original at 51b6ccb."
    test "$(head -n 1 "src/alphaarena/$relative")" = "$expected"
done <"$dir/notice"
grep -rl --include='*.mojo' '^# Adapted from AlphaDefect' src/alphaarena | sed 's|^src/alphaarena/||' | sort >"$dir/headers"
cut -d' ' -f2 "$dir/notice" | sort | cmp - "$dir/headers"
(cd third_party/alphadefect && sha256sum --quiet -c SHA256SUMS)
echo 'CLI integration checks passed'
