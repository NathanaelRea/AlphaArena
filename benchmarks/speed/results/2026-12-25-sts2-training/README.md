# STS2 training throughput on the RX 9070 XT

See [round two](round-two.md) for GPU kernels and actor memory, and
[round three](round-three.md) for asynchronous actor replies, batch sizing and
transformer memory traffic.

This measures the [all-character training recipe](../../../sts2/train.toml) at
a fixed point in training. The trainer used four logical actors with 32 games
each, a 65,536-decision target, two PPO epochs, 8,192-decision minibatches and
a 1,792 MiB learner budget. Games finish before collection stops, so each update
contains more decisions than the target.

The optimized build processed **16,867 fresh decisions/s** across the middle
updates, up from **11,327** (48.9% higher throughput). Each trial trained
750,616 fresh decisions in that window.

| Build | First trial, steps/s | Second trial, steps/s | Mean PPO time | Mean update time |
|---|---:|---:|---:|---:|
| Original | 10,942 | 11,740 | 8.00 s | 8.28 s |
| Optimized | 16,013 | 17,816 | 5.26 s | 5.56 s |

Including the first and last updates gives 11,163 and 16,185 steps/s
respectively. The time spent waiting for collection after PPO averaged
0.25 s per update before the change and 0.27 s afterwards in the middle window.

## What changed

- The learner used to finish every backward pass before preparing more input.
  With a fully device-resident PPO loss, the CPU can now assemble the next batch
  after the loss statistics arrive. It waits for the GPU before uploading indices
  or features into reused buffers. The last batch still waits before the optimizer.
- RDNA 4 weight-gradient kernels now reuse base addresses and specialize common
  matrix strides. The feed-forward block writes the GELU activation in the BF16
  format already required by its two consumers. The pre-activation and gradient
  accumulation stay FP32. Device batch boundaries are unchanged.
- Two actor processes each combine inference for two logical actors, including
  the rounds when most of their games have finished. The learner still gets four
  ordered replies. Seeds, quotas and per-message limits are unchanged. Set
  `--set train.pair_actors=false` to use four processes with the new learner.

## Measurement

On 25 December 2026, a Ryzen 7 9800X3D and Radeon RX 9070 XT ran four trials
in order A1, B1, B2, A2. A used `c7a54ff` and its original recipe. B used
`6ee1893` and the same recipe with `--set train.pair_actors=true`. Both used
the same native STS2 simulator, version `0.111-aa2`. The separate long-running
trainer was stopped. Parity jobs remained active, and some test compilation
overlapped the first control. These are short measurements on a shared machine.

Each trial resumed from a copy of version 10,500 without the pending rollout
directory. The ascension list was fixed at eleven copies of each of 0, 1 and 2
followed by one each of 3 through 10. The runs used `train.total_updates=10510`
and `train.checkpoint_every=0`, with a fresh output directory for each trial.
The simulator data and checkpoint are local inputs and are not included.

Use the [per-update measurements](updates.jsonl) to reproduce the rates. Sum
`fresh_steps` and divide by the sum of `update_s` across updates 2 through 9
in each trial. This excludes the first collection and the final update without
concurrent collection. Actor and learner times overlap.

## Correctness

Earlier prototypes sometimes diverged when the next batch could issue uploads
while backpropagation was still in flight. The measured build waits before
any such upload. The precise cause of the earlier divergence was not isolated.

All four runs matched on every non-timing training metric, including the number
of device batches and trunk rows. No update skipped a minibatch or reported
simulator errors, stale steps or discarded steps. The [checkpoint comparison](../../checkpoint_hash.py)
matched model weights, moving averages, optimizer and random state, plus metadata
excluding timestamps, paths and configuration. It reported these hashes.

| Version | Checkpoint tensor and state hash |
|---|---|
| 10,500 | `3fd4090e7b9acad9187ed3a4b21eb8051f8c8b38f63ab79e68b2438d360c5ac5` |
| 10,510 | `6db147ca519b514db132474ac0c9185aab5212b7d238c0fdf3870df5343e06df` |
