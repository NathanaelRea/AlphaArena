#!/usr/bin/env bash
# train.overlap: actors collect the next batch while the learner updates on the last one.
# Black-box checks of the compiled binary on the CPU. AA picks the binary (default ./alphaarena).
set -euo pipefail
aa=${AA:-./alphaarena}
dir=$(mktemp -d)
trap 'rm -rf -- "$dir"' EXIT
toy=configs/toy.toml
mp=configs/toy_mp.toml
# Everything in a metrics row that does not depend on the clock.
stable='del(.time, .elapsed_s, .steps_per_s, .trained_steps_per_s, .t_collect, .t_ppo, .t_publish,
    .actor_timing, .ppo_timing, .update_s, .hints)'
rows() { jq -c "$stable" "$1/metrics.jsonl"; }
same() { diff <(rows "$1") <(rows "$2") >/dev/null || { echo "metrics differ: $1 $2" >&2; exit 1; }; }

# Pairing must preserve logical replies, uneven quotas, and the pending job on resume.
paired=(--set train.n_actors=4 --set train.envs_per_actor=6 --set train.batch_games=true
    --set train.actor_threads=1 --set train.learner_threads=1 --set train.epochs=1
    --set train.steps_per_update=301 --set train.minibatch=64 --set train.overlap=true
    --set model.d_model=16 --set model.head_hidden=16 --set model.n_layers=1
    --set model.n_heads=2 --set eval.background=false)
for pair in false true; do
    "$aa" train configs/deckbuilder.toml --run-dir "$dir/pair-$pair" "${paired[@]}" \
        --set train.pair_actors=$pair --set train.total_updates=2 >/dev/null
done
same "$dir/pair-false" "$dir/pair-true"
for pair in false true; do
    "$aa" train configs/deckbuilder.toml --resume "$dir/pair-$pair" "${paired[@]}" \
        --set train.pair_actors=true --set train.total_updates=3 >/dev/null
done
same "$dir/pair-false" "$dir/pair-true"
if "$aa" train configs/deckbuilder.toml --run-dir "$dir/odd" "${paired[@]}" \
    --set train.pair_actors=true --set train.n_actors=3 --set train.total_updates=1 \
    >"$dir/odd.log" 2>&1; then
    echo "pairing accepted an odd actor count" >&2
    exit 1
fi
grep -q train.pair_actors "$dir/odd.log"

for envs in 12 24; do
    one=(--set train.n_actors=1 --set train.envs_per_actor=$envs --set train.epochs=2
        --set train.steps_per_update=256 --set train.minibatch=64 --set train.checkpoint_every=1
        --set eval.background=false)
    on=("${one[@]}" --set train.overlap=true)
    run=$dir/toy$envs

    # The default stays synchronous: every batch is from the version it trains, and no job is pinned.
    "$aa" train "$toy" --run-dir "$run/sync" "${one[@]}" --set train.total_updates=4 >/dev/null
    jq -es 'length == 4 and all(.[]; .lag_mean == 0 and (has("overlap") | not))' "$run/sync/metrics.jsonl" >/dev/null
    test ! -e "$run/sync/inflight"

    # Pipelined: the first two batches are from the starting policy, then each batch is one version
    # behind. No step is stale, and the seeds of consecutive batches are contiguous.
    "$aa" train "$toy" --run-dir "$run/full" "${on[@]}" --set train.total_updates=6 >/dev/null
    jq -es --argjson first "$(jq '.seed_range[0]' <(head -1 "$run/sync/metrics.jsonl"))" '
        length == 6
        and all(.[]; .overlap and .stale_steps == 0 and .fresh_steps == .policy_steps and .fresh_steps > 0
            and .behavior_version == ([.version - 2, 0] | max)
            and .lag_mean == (if .version == 1 then 0 else 1 end))
        and .[0].seed_range[0] == $first
        and all(range(1; length) as $i | .[$i].seed_range[0] == .[$i - 1].seed_range[1] + 1; .)
        and all(.[]; .next_seed == .seed_range[1] + 1)' "$run/full/metrics.jsonl" >/dev/null
    # The first batch does not depend on the mode: same seeds, same weights, same update.
    diff <(rows "$run/sync" | head -1 | jq -c 'del(.overlap, .behavior_version)') \
        <(rows "$run/full" | head -1 | jq -c 'del(.overlap, .behavior_version)') >/dev/null
    # The job planned behind the last update is pinned with its weights, and was not left running.
    jq -e '.version == 5 and .start == '"$(jq '.next_seed' "$run/full/summary.json")" "$run/full/inflight/job.json" >/dev/null
    jq -e '.stop_reason == "total_updates" and .version == 6' "$run/full/summary.json" >/dev/null
    test -s "$run/full/inflight/policy.aa"

    # Timing does not change the result.
    "$aa" train "$toy" --run-dir "$run/again" "${on[@]}" --set train.total_updates=6 >/dev/null
    same "$run/full" "$run/again"

    # A run stopped at a boundary and resumed continues exactly as the uninterrupted one, in place
    # and into another run directory.
    "$aa" train "$toy" --run-dir "$run/part" "${on[@]}" --set train.total_updates=2 >/dev/null
    "$aa" train "$toy" --resume "$run/part" --run-dir "$run/branch" "${on[@]}" --set train.total_updates=6 >/dev/null
    "$aa" train "$toy" --resume "$run/part" "${on[@]}" --set train.total_updates=4 >/dev/null
    "$aa" train "$toy" --resume "$run/part" "${on[@]}" --set train.total_updates=6 >/dev/null
    same "$run/full" "$run/part"
    diff <(rows "$run/full" | tail -4) <(rows "$run/branch") >/dev/null
done

# total_env_steps is a boundary too.
"$aa" train "$toy" --run-dir "$dir/steps" "${on[@]}" --set train.total_env_steps=900 >/dev/null
jq -e '.stop_reason == "total_env_steps" and .env_steps >= 900' "$dir/steps/summary.json" >/dev/null
steps=$(jq '.version' "$dir/steps/summary.json")
"$aa" train "$toy" --resume "$dir/steps" "${on[@]}" --set train.total_updates=$((steps + 2)) >/dev/null
"$aa" train "$toy" --run-dir "$dir/steps_full" "${on[@]}" --set train.total_updates=$((steps + 2)) >/dev/null
same "$dir/steps_full" "$dir/steps"

# Changing mode on resume: neither direction reuses or skips a seed, and a synchronous run drops the
# pinned job (it collects those seeds with the current weights instead).
"$aa" train "$toy" --run-dir "$dir/mode" "${on[@]}" --set train.total_updates=2 >/dev/null
"$aa" train "$toy" --resume "$dir/mode" "${one[@]}" --set train.total_updates=4 >/dev/null
"$aa" train "$toy" --resume "$dir/mode" "${on[@]}" --set train.total_updates=7 >/dev/null
jq -es 'length == 7
    and all(range(1; length) as $i | .[$i].seed_range[0] == .[$i - 1].seed_range[1] + 1; .)
    and ([.[] | .lag_mean] == [0, 1, 0, 0, 0, 1, 1])
    and ([.[] | has("overlap")] == [true, true, false, false, true, true, true])
    and all(.[]; .stale_steps == 0)' "$dir/mode/metrics.jsonl" >/dev/null

# An older checkpoint of the run does not match the pinned job: it starts a new one at lag 0.
"$aa" train "$toy" --resume "$run/full/checkpoints/v000003.aa" --run-dir "$dir/old" "${on[@]}" \
    --set train.total_updates=5 >/dev/null
jq -es '[.[] | .lag_mean] == [0, 1] and [.[] | .behavior_version] == [3, 3]
    and .[0].seed_range[0] == '"$(sed -n 3p "$run/full/metrics.jsonl" | jq '.next_seed')" "$dir/old/metrics.jsonl" >/dev/null

# A batch that is one version old needs max_staleness >= 1.
if "$aa" train "$toy" --run-dir "$dir/stale" "${on[@]}" --set train.max_staleness=0 2>"$dir/stale.log"; then exit 1; fi
grep -q 'train.overlap needs train.max_staleness' "$dir/stale.log"
test ! -e "$dir/stale/checkpoints/latest.aa"

# Two actors, a snapshot pool that evicts on every update and a frozen member: pool results follow
# members by id across the eviction, never a member the job did not meet.
seats=(--set train.n_actors=2 --set train.envs_per_actor=12 --set train.epochs=2 --set train.steps_per_update=96
    --set train.minibatch=16 --set train.checkpoint_every=1 --set eval.background=false --set train.overlap=true
    --set selfplay.snapshot_every=1 --set selfplay.pool_size=2 --set selfplay.snapshot=0.5 --set selfplay.current=0.2)
"$aa" train "$mp" --run-dir "$dir/seed" "${seats[@]}" --set train.overlap=false --set train.total_updates=1 >/dev/null
"$aa" train "$mp" --run-dir "$dir/mix" "${seats[@]}" --set "selfplay.frozen_paths=[\"$dir/seed\"]" \
    --set selfplay.frozen=0.3 --set train.total_updates=6 >/dev/null
jq -es 'all(.[]; .stale_steps == 0 and (.selfplay.members | length) == 2
        and (.score_by_member | keys) - .selfplay.members == [])
    and (.[-1].pool == [5, 6])
    and ([.[] | .score_by_member | keys[]] | unique | length) >= 3' "$dir/mix/metrics.jsonl" >/dev/null
jq -e '[.members[] | select(.kind == "snapshot") | .version] == [5, 6]
    and ([.members[] | .games] | add) > 0' "$dir/mix/pool/index.json" >/dev/null
jq -e '.version == 5 and (.opponents | length) == 2' "$dir/mix/inflight/job.json" >/dev/null
test -s "$dir/mix/inflight/opponent-1.aa"
mixed=("${seats[@]}" --set "selfplay.frozen_paths=[\"$dir/seed\"]" --set selfplay.frozen=0.3)
"$aa" train "$mp" --run-dir "$dir/mix_part" "${mixed[@]}" --set train.total_updates=3 >/dev/null
"$aa" train "$mp" --resume "$dir/mix_part" "${mixed[@]}" --set train.total_updates=6 >/dev/null
same "$dir/mix" "$dir/mix_part"
# Resume is exact with the pool too: the pinned job keeps its opponents, one of them evicted since.
"$aa" train "$mp" --run-dir "$dir/mp" "${seats[@]}" --set train.total_updates=6 >/dev/null
"$aa" train "$mp" --run-dir "$dir/mp_part" "${seats[@]}" --set train.total_updates=3 >/dev/null
test -s "$dir/mp_part/inflight/opponent-0.aa"
"$aa" train "$mp" --resume "$dir/mp_part" "${seats[@]}" --set train.total_updates=6 >/dev/null
same "$dir/mp" "$dir/mp_part"

# A signal stops at the next boundary with the running job abandoned: no worker outlives the run,
# the checkpoint is valid, and the resumed run goes on from the pinned job without a seed gap.
slow=("${on[@]}" --set train.steps_per_update=4096 --set train.envs_per_actor=24 --set train.time_limit_minutes=0)
"$aa" train "$toy" --run-dir "$dir/stop" "${slow[@]}" >"$dir/stop.log" 2>&1 &
pid=$!
for _ in $(seq 600); do
    if [ -s "$dir/stop/metrics.jsonl" ] && [ "$(wc -l <"$dir/stop/metrics.jsonl")" -ge 2 ]; then break; fi
    sleep 0.05
done
children=$(pgrep -P "$pid")
test -n "$children"
kill -TERM "$pid"
wait "$pid"
jq -e '.stop_reason == "signal" and .version >= 2' "$dir/stop/summary.json" >/dev/null
at=$(jq '.version' "$dir/stop/summary.json")
jq -e --argjson at "$at" '.version == $at - 1 and .start == '"$(jq '.next_seed' "$dir/stop/summary.json")" \
    "$dir/stop/inflight/job.json" >/dev/null
for child in $children; do
    if kill -0 "$child" 2>/dev/null; then echo "a worker outlived the run" >&2; exit 1; fi
done
"$aa" train "$toy" --resume "$dir/stop" "${slow[@]}" --set train.total_updates=$((at + 2)) >/dev/null
jq -es --argjson at "$at" 'length == $at + 2
    and all(range(1; length) as $i | .[$i].seed_range[0] == .[$i - 1].seed_range[1] + 1; .)
    and all(.[1:][]; .lag_mean == 1) and all(.[]; .stale_steps == 0)' "$dir/stop/metrics.jsonl" >/dev/null

# The time limit is not a planned boundary either: the job in flight is dropped the same way.
"$aa" train "$toy" --run-dir "$dir/time" "${slow[@]}" --set train.time_limit_minutes=0.03 >/dev/null
jq -e '.stop_reason == "time_limit"' "$dir/time/summary.json" >/dev/null

# A remote actor submits through the same one-job queue. A zero port lets
# the kernel choose a free loopback port even with other tests running.
head -c32 /dev/urandom | base64 >"$dir/token"
timeout 30s stdbuf -oL "$aa" train "$toy" --run-dir "$dir/remote" \
    --set train.device=cpu --set train.n_actors=0 --set train.bridge.enabled=true \
    --set train.bridge.bind=127.0.0.1 --set train.bridge.port=0 --set train.bridge.token_file="$dir/token" \
    --set train.bridge.wait_seconds=14 --set train.overlap=true --set train.batch_games=true \
    --set train.steps_per_update=512 --set train.total_updates=5 --set train.learner_threads=1 \
    --set eval.background=false >"$dir/learn.log" 2>&1 &
learner=$!
for _ in $(seq 100); do
    if grep -q 'bridge: listening on' "$dir/learn.log"; then break; fi
    sleep 0.1
done
host=$(awk '/bridge: listening on/{print $NF;exit}' "$dir/learn.log")
if [[ -z "$host" ]] || ! timeout 30s "$aa" actor "$toy" --connect "$host" \
    --token-file "$dir/token" --actors 1 --set train.actor_device=cpu --set train.actor_threads=1 \
    --set train.batch_games=true; then
    wait "$learner" || true
    cat "$dir/learn.log" >&2
    exit 1
fi
wait "$learner" || { cat "$dir/learn.log" >&2; exit 1; }
jq -se 'length == 5 and all(.[]; .remote_messages == 1 and .stale_steps == 0 and
    .lag_mean == (if .version > 1 then 1 else 0 end))' "$dir/remote/metrics.jsonl" >/dev/null
echo "overlap tests passed"
