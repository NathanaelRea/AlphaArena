#!/usr/bin/env bash
# Optional GPU test. Run from the repository root on a machine with an accelerator.
set -euo pipefail
dir=$(mktemp -d)
trap 'rm -rf -- "$dir"' EXIT
for threads in 1 2; do
    ./alphaarena train configs/toy.toml --run-dir "$dir/$threads" \
        --set train.device=gpu --set train.actor_device=cpu \
        --set train.learner_threads="$threads" --set train.actor_threads=1 \
        --set train.n_actors=1 --set train.envs_per_actor=4 \
        --set train.steps_per_update=128 --set train.minibatch=64 \
        --set train.total_updates=2 --set eval.background=false
    jq -se --argjson threads "$threads" '
      length == 2 and all(.[];
        .ppo_timing as $t |
        $t.device and $t.threads == $threads and $t.device_batches > 0 and
        $t.max_device_backward_s > 0 and
        $t.device_backward_s >= $t.max_device_backward_s and
        $t.head_backward_s >= 0 and $t.embed_backward_s >= 0 and $t.loss_s >= 0 and
        ($t.loss_s + $t.head_backward_s + $t.device_backward_s + $t.embed_backward_s)
          <= $t.backward_thread_s + 0.0001)
    ' "$dir/$threads/metrics.jsonl"
    jq -e '.totals | .errors == 0 and .skipped == 0' "$dir/$threads/summary.json"
done

# Check that eval actually uses device batches and returns one decision per turn.
./alphaarena eval configs/toy.toml --player "$dir/2" --device gpu --envs 4 \
    --seeds 11 --record-actions --json "$dir/eval.json"
jq -e '.latency_batch == 4 and .latency_samples == ([.games_detail[].steps] | add)
       and .errors == 0 and all(.games_detail[]; (.actions | length) == .steps)' "$dir/eval.json" >/dev/null
