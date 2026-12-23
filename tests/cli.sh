#!/usr/bin/env bash
# Black-box checks of the compiled binary, including child processes.
set -euo pipefail
dir=$(mktemp -d)
trap 'rm -rf -- "$dir"' EXIT
toy=configs/toy.toml
mp=configs/toy_mp.toml
for cmd in solve optimize schema check check-determinism bench serve check-gpu train actor eval compare sweep league plateau report trial checkpoint; do
    ./alphaarena "$cmd" --help | grep -q usage
done
if ./alphaarena schema "$toy" --set train.unknown=3 2>/dev/null; then exit 1; fi
if ./alphaarena train "$toy" --set train.gamma=1.1 --run-dir "$dir/bad" 2>/dev/null; then exit 1; fi
if ./alphaarena serve "$toy" 2>/dev/null; then exit 1; fi
if ./alphaarena eval "$toy" --seeds test --player random --set seeds.test_start=100000 2>/dev/null; then exit 1; fi
./alphaarena schema "$toy" --json - | jq -e '.game == "toy_duel" and (.hash | length) == 64' >/dev/null
./alphaarena check-determinism "$mp" --games 4 --snapshot-tests 4 --json - | jq -e '.ok' >/dev/null
./alphaarena bench "$toy" --hints --envs 2 --seconds 0.05 --json - | jq -e '.steps_per_second > 0' >/dev/null

./alphaarena eval configs/diagnostic_recall.toml --seeds 12 --player reference \
    --record-actions --json "$dir/perfect.json" > "$dir/perfect.log"
grep -q 'at least 99% wins' "$dir/perfect.log"
jq -e '.near_perfect and .wins == 12 and all(.games_detail[]; (.actions | length) == .steps)' "$dir/perfect.json" >/dev/null

./alphaarena eval configs/skirmish.toml --seeds 16 --player reference --opponent reference \
    --settings bot=optimal --record-actions --json "$dir/seats.json" > "$dir/seats.log"
grep -q 'seat 0 of 2 won 8/8' "$dir/seats.log"
jq -e '(.near_perfect | not) and .wins == 8 and .near_perfect_seats == {"seat 0 of 2":{"games":8,"wins":8}}' "$dir/seats.json" >/dev/null
python3 -m benchmarks.audit "$dir/seats.json" --replay configs/skirmish.toml >/dev/null

./alphaarena eval configs/skirmish.toml --seeds 2 --player reference --opponent reference \
    --set eval.max_steps=1 --record-actions --json "$dir/limits.json" > "$dir/limits.log"
jq -e '.max_steps == 1' "$dir/limits.json" >/dev/null
grep -q '2/2 games ended with errors or cutoffs' "$dir/limits.log"
python3 -m benchmarks.audit "$dir/limits.json" --replay configs/skirmish.toml --allow-cutoffs \
    | jq -e '.cutoffs == [0,1]' >/dev/null

small=(--set train.steps_per_update=32 --set train.minibatch=16 --set train.epochs=1 --set train.checkpoint_every=1)
./alphaarena train "$toy" --run-dir "$dir/run" "${small[@]}" --set train.total_updates=2 --set eval.games=4 --set eval.every=1
test -s "$dir/run/checkpoints/v000001.aa"
if ./alphaarena eval "$toy" --player "rollout:$dir/run" --seeds 1 \
    --set hints.lookahead.enabled=true 2>"$dir/unfair.log"; then exit 1; fi
grep -q 'fair checkpoint planning excludes' "$dir/unfair.log"
./alphaarena eval "$toy" --player "rollout:$dir/run" --seeds 2 --set plan.worlds=1 --json "$dir/fair.json"
jq -e '.fair and .assistance.search.enabled and .assistance.search.planner == "rollout"' "$dir/fair.json" >/dev/null
test -s "$dir/run/best/best.aa"
test -z "$(find "$dir/run" -name '*.tmp' -print -quit)"
jq -e '.errors == 0 and .scalars.turns > 0' "$dir/run/eval.jsonl" >/dev/null
./alphaarena train "$toy" --resume "$dir/run" "${small[@]}" --set train.total_updates=3 --set eval.background=false
jq -se 'map(.version) == [1,2,3] and all(.[]; .fresh_steps >= 32 and .skipped == 0 and .grad_norm > 0) and .[2].seed_range[0] >= .[1].next_seed' "$dir/run/metrics.jsonl" >/dev/null
jq -e '(.sessions | length) == 2 and .sessions[1].resumed_from != ""' "$dir/run/run.json" >/dev/null
test "$(./alphaarena checkpoint "$toy" --checkpoint "$dir/run" --reset-optimizer --out "$dir/start.aa")" = 3
./alphaarena eval "$toy" --player "$dir/start.aa" --seeds 6 --csv "$dir/eval.csv" --json "$dir/eval.json"
jq -e '.games == 6 and .errors == 0 and .scalars.turns > 0 and .parameters > 0 and .latency_batch == 1 and .latency_samples > 0 and .latency_ms >= 0 and .p95_ms >= 0' "$dir/eval.json" >/dev/null
# Native public history, cut bootstrapping and a cosine entropy schedule (#13, #14).
assist=("${small[@]}" --set train.total_updates=2 --set eval.background=false --set history.enabled=true --set train.truncation=bootstrap --set train.max_game_steps=3 --set train.entropy_coef_final=0.001 --set train.entropy_decay_end=3 --set train.entropy_schedule=cosine)
./alphaarena train "$toy" --run-dir "$dir/assist" "${assist[@]}"
jq -se 'all(.[]; .bootstrapped > 0 and .bootstrapped_trajectories > 0)' "$dir/assist/metrics.jsonl" >/dev/null
./alphaarena eval "$toy" --player "$dir/assist" --seeds 4 --set history.enabled=true --set eval.repeat_penalty=1 --json "$dir/assist.json"
jq -e '.games == 4 and (.assistance_mismatches | length) == 1' "$dir/assist.json" >/dev/null
# Model inference can run concurrently. Forced actions, sampling and history
# must still follow each seed when an environment starts another game.
echo '{"mode":"branch","branches":{"1":{"step":0,"action":0}}}' >"$dir/branch.json"
for envs in 1 3; do
    ./alphaarena eval "$toy" --player "$dir/assist" --seeds 11 --sample --record-actions \
        --intervene "$dir/branch.json" --envs "$envs" --set history.enabled=true \
        --set eval.repeat_penalty=1 --json "$dir/turns-$envs.json"
done
jq -se '.[0].games_detail == .[1].games_detail and .[0].latency_samples == .[1].latency_samples' "$dir"/turns-*.json >/dev/null
# Recall has forced turns followed by just a few distinct public inputs. Each
# game must still remember its own cue and sample independently of the batch.
recall=configs/diagnostic_recall.toml
./alphaarena train "$recall" --run-dir "$dir/recall" "${small[@]}" --set train.total_updates=1 --set eval.background=false
for envs in 1 16; do
    ./alphaarena eval "$recall" --player "$dir/recall" --seeds 51 --sample --record-actions \
        --envs "$envs" --json "$dir/recall-$envs.json"
done
jq -se '.[0].games_detail == .[1].games_detail and all(.[]; .errors == 0 and
    .latency_samples == ([.games_detail[].steps] | add))' "$dir"/recall-*.json >/dev/null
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
for envs in 1 4; do
    ./alphaarena eval "$mp" --player "$dir/mp" --opponent random --sample --record-actions \
        --seeds 13 --envs "$envs" --set hints.lookahead.enabled=true --json "$dir/multi-$envs.json"
done
jq -se '.[0].games_detail == .[1].games_detail and .[0].latency_samples == .[1].latency_samples' "$dir"/multi-*.json >/dev/null
./alphaarena train "$mp" --resume "$dir/mp" --run-dir "$dir/branch" "${seats[@]}" --set train.total_updates=3
jq -e '.pool == [2,3] and .errors == 0 and .hints.decisions > 0' "$dir/branch/metrics.jsonl" >/dev/null
cmp "$dir/mp/pool/v000002.aa" "$dir/branch/pool/v000002.aa"
./alphaarena league "$mp" --players "$dir/branch" random reference --games 3 --bootstrap 2 --out "$dir/league" --set hints.lookahead.enabled=true
test -s "$dir/league/ratings.csv"
test -s "$dir/league/pairwise.csv"
test -s "$dir/league/games.csv"
# Opponent mixture, curriculum stages and pool provenance across a resume. Stage 0 plays two seats against
# the reference bot; from version 1 the other seats are a frozen checkpoint or random play.
mix=("${seats[@]}" --set train.steps_per_update=96 --set "selfplay.frozen_paths=[\"$dir/mp\"]" --set selfplay.snapshot_sampling=hard
    --set 'selfplay.curriculum=[{"from":0,"current":0,"snapshot":0,"reference":1,"settings":{"players":2}},{"from":1,"current":0,"snapshot":0,"reference":0,"random":1,"frozen":1}]')
./alphaarena train "$mp" --run-dir "$dir/mix" "${mix[@]}" --set train.total_updates=2
cmp "$dir/mp/checkpoints/latest.aa" "$dir/mix/pool/frozen/mp-latest.aa"
before=$(jq -e '.members[] | select(.kind == "frozen" and .id == "mp-latest") | .games' "$dir/mix/pool/index.json")
test "$before" -gt 0
./alphaarena train "$mp" --resume "$dir/mix" "${mix[@]}" --set train.total_updates=4
jq -es '.[0].selfplay.stage == 0 and .[0].selfplay.settings.players == 2 and (.[0].score_by_opponent | keys) == ["reference"]
    and (.[0].score_by_seat | keys) == ["seat 0 of 2", "seat 1 of 2"] and .[3].selfplay.stage == 1
    and .[3].selfplay.members == ["frozen:mp-latest"] and .[3].score_by_member["frozen:mp-latest"].n > 0
    and ([.[1:][] | .score_by_opponent | keys[]] | unique) - ["frozen", "random", "random+frozen"] == []
    and .[3].forgetting >= 0 and .[3].pool == [3, 4]' "$dir/mix/metrics.jsonl" >/dev/null
jq -e --argjson before "$before" '(.members | map(select(.kind == "snapshot") | .version)) == [3, 4]
    and (.members[] | select(.kind == "frozen") | .games > $before and (.source | endswith("/mp")) and (.origin | endswith("/mix")))
    and (.members[] | select(.version == 4) | .env_steps > 0)' "$dir/mix/pool/index.json" >/dev/null
# The evaluation panel is its own list: a held-out checkpoint next to the bots, every seat played.
./alphaarena train "$mp" --resume "$dir/mix" "${mix[@]}" --set train.total_updates=5 --set eval.background=true \
    --set eval.every=5 --set eval.games=6 --set "eval.opponents=[\"reference\",\"random\",\"$dir/branch\"]"
jq -e --arg held "$dir/branch" '.version == 5 and .exploitability.gap >= -1 and (.exploitability.opponent | length) > 0
    and .forgetting.max == 0 and (.by_opponent[$held].by_seat | length) == 3 and .by_opponent[$held].in_training == false
    and .by_opponent.random.in_training == true and .by_opponent.reference.in_training == true' "$dir/mix/eval.jsonl" >/dev/null
if ./alphaarena train "$mp" --run-dir "$dir/overlap" "${mix[@]}" --set "eval.opponents=[\"$dir/mp/checkpoints/latest.aa\"]" 2>"$dir/overlap.log"; then
    exit 1
fi
grep -q "eval.opponents must not contain" "$dir/overlap.log"
./alphaarena league "$mp" --players "$dir/mix/pool" "$dir/mix" reference --per-run 2 --games 3 --bootstrap 2 --out "$dir/pool-league" --set hints.lookahead.enabled=true
jq -e '(.ratings | length) == 5 and (.ratings[0].by_seat | length) == 3 and (.ratings[0].exploitability.worst_opponent | length) > 0
    and (.mixtures | length) == 4 and ([.mixtures[0].opponents[].weight] | add) > 0.999 and (.forgetting | type) == "array"' "$dir/pool-league/league.json" >/dev/null
test -s "$dir/pool-league/seats.csv"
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
    expected="# Adapted from AlphaDefect (https://github.com/hmty-CHEN/AlphaDefect-Public, MIT, (c) 2026 Qiyue Chen), $original at 51b6ccb."
    test "$(head -n 1 "src/alphaarena/$relative")" = "$expected"
done <"$dir/notice"
grep -rl --include='*.mojo' '^# Adapted from AlphaDefect' src/alphaarena | sed 's|^src/alphaarena/||' | sort >"$dir/headers"
cut -d' ' -f2 "$dir/notice" | sort | cmp - "$dir/headers"
grep -q 'Copyright (c) 2026 Qiyue Chen' LICENSE
echo 'CLI integration checks passed'
