# Mojo GPU training experiments, 25 December 2026

The reference is `e7b90d2`, including the [previous three rounds](../../../../docs/performance-log.md).
The candidate contains the FP32 projection kernels and categorical GPU
value head in this change. The tests ran on a
Ryzen 7 9800X3D and Radeon RX 9070 XT with Mojo 1.2.0. The original trainer
stayed paused. Parity workers were active and some compilation overlapped
the runs. GPU timing jobs ran serially. Absolute speeds on this shared host
vary enough to obscure small gains.

## End-to-end training

The FP32 workloads ran in A1, D1, D2, A2 order. A is the reference and D
is the candidate. The BF16 trials used a different order, detailed below. Sum
`fresh_steps` and divide by total `update_s` over both repetitions, omitting
the first and last update of each trial. The first includes startup and the
last has no simultaneous collection in the pipelined recipe. For learner
throughput use the same numerator and `t_ppo` as the denominator. Actor
inference time overlaps learning when pipelined.

| Workload | Control, decisions/s | Candidate, decisions/s | Overall ratio | PPO ratio |
|---|---:|---:|---:|---:|
| [Resumed BF16](fable.jsonl) | 19,056 | 19,491 | 1.02× | 1.02× |
| [Deckbuilder](deckbuilder.jsonl) | 3,794 | 26,787 | 7.06× | 10.64× |
| [Solitaire](solitaire.jsonl) | 1,076 | 9,168 | 8.52× | 9.87× |
| [Toy](toy.jsonl) | 51,621 | 54,791 | 1.06× | 1.11× |

### Why private categories matter

Previously, a single privileged categorical field sent the value head to the
CPU. That also disabled the device loss. Each device batch had to transfer
the token representations to the CPU and their gradients back to the GPU.
The new path projects every private label once per device batch and pools
the tokens for each label before applying the gate. It reuses the existing
embedding projection and gradient kernels. Policy inputs are unchanged.

With `model.gpu_value=true`, the device path covers up to 64 private labels
in total. Private references and larger vocabularies keep the CPU path.
Each label adds a gate row per frame and can widen the coefficient array by
one float per token. The projected table needs one vector per label, reused
for its gradient. All allocations count against the existing arenas, so a
large batch may split earlier. Pooling and GPU arithmetic change rounding
on newly supported schemas. Compare work per second across training runs
and check output and gradient tolerances on fixed frames.

One additional trial per game (C1 in the raw data) kept the original FP32
kernels and enabled only the categorical critic change. It reached 22,987
decisions/s in Deckbuilder and 8,572 in Solitaire. Each C1 checkpoint and
all its non-timing metrics matched both corresponding D trials. The critic
change accounts for most of the gain. Across the measured windows all four
workloads had matching decision counts between control and candidate.

On the two categorical workloads, the CPU and GPU critics produced small
floating-point differences starting at the first update. On Solitaire the
number of decisions differed in the final, untimed update. Each build
repeated exactly. On Toy the builds also matched each other, but the
candidate varied from 69,848 to 45,075 decisions/s. The fixed-rollout
results below provide a better estimate of the FP32 kernels' contribution.

To reproduce the FP32 training measurements, build each revision with
`mojo build -O3 -I src -Xlinker target/release/libaa_io.a src/main.mojo -o runs/aa`.
Build the simulator libraries once and use the same ones for both binaries.
Use a fresh output directory for each run. The following shell function takes
the configuration name, output directory and number of updates.

```sh
train_trial() {
    runs/aa train "configs/$1.toml" --run-dir "$2" \
        --set train.total_updates="$3" --set train.checkpoint_every=0 \
        --set train.device=gpu --set train.actor_device=gpu \
        --set train.n_actors=1 --set train.actor_threads=1 --set train.learner_threads=1 \
        --set train.envs_per_actor=64 --set train.batch_games=true --set train.overlap=false \
        --set train.steps_per_update=4096 --set train.minibatch=512 --set train.epochs=2 \
        --set train.gpu_optimizer=true --set train.gpu_loss=true \
        --set model.gpu_embeddings=true --set model.gpu_value=true --set eval.background=false
}
train_trial deckbuilder runs/deckbuilder-trial 8
train_trial solitaire runs/solitaire-trial 4
train_trial toy runs/toy-trial 8
```

The first Solitaire control was stopped cleanly at update four. The other
Solitaire trials set that limit at startup. A second control was interrupted
after one update and rerun from scratch. Only the completed trial is included.
Full games can overshoot the 4,096-step target substantially.

### Resumed BF16 training

The [training recipe](../../../sts2/train.toml) uses two pairs of actors
and 8,192 decisions per minibatch. Its critic was already on the GPU.
The simulator was version `0.111-aa2`. Follow the [same checkpoint and
curriculum procedure](../2026-12-25-sts2-training/README.md#measurement)
using the current recipe and the same local checkpoint at 10,500. Only the
[per-update measurements](fable.jsonl) are included.

The order here was A1, B1, B2, A2, B3, D1, D2. B included an attention
prototype described below. The two D trials ran after the two controls, so
a change in machine load could explain the small 2.3% difference. Each
build processed 1,501,232 decisions over its timed windows. Average PPO
time changed from 4.560 to 4.482 s and collection wait from 316 to 289 ms.

Both D trials and both controls matched on all non-timing training metrics,
device batch counts and [checkpoint state](../../checkpoint_hash.py), including
the moving averages, optimizer and RNG. At version 10,510 the state hash was
`6db147ca519b514db132474ac0c9185aab5212b7d238c0fdf3870df5343e06df`.
No training update in these runs reported errors, skipped minibatches,
discarded steps or stale steps.

## Isolated measurements

The [fixed-rollout benchmark](../../fp32_replay.mojo) uses a CPU worker to
generate trajectories once and replays them for 48 GPU PPO updates. Copy the
harness into both source trees and follow its header. This measures learner
speed only. The policy continues updating on the same data, so these results
say nothing about learning quality. The [timings](replay.jsonl) compare
the FP32 kernels alone (B) against the reference (A). Drop the first four updates
of each trial and average the remaining 88 per build. All final checkpoints
matched byte for byte within each workload.

| Configuration | Width | Minibatch | Mean PPO, control | Mean PPO, FP32 | Throughput change |
|---|---:|---:|---:|---:|---:|
| Toy | 32 | 256 | 14.64 ms | 15.37 ms | −4.7% |
| Toy | 64 | 512 | 20.27 ms | 17.53 ms | +15.6% |
| Toy | 128 | 1,024 | 27.62 ms | 23.92 ms | +15.4% |
| Toy multiplayer | 64 | 512 | 43.29 ms | 32.72 ms | +32.3% |

The two middle workloads were consistent across repetitions. The smallest
candidate varied from 18.50 to 12.24 ms and the multiplayer control varied
from 36.74 to 49.84 ms. Treat those two changes as inconclusive. The FP32
kernels prefetch inputs and select tile sizes by output volume, preserving
each dot product's order and the weight-gradient segment boundaries.

## Deferred attention prototype

For [actor inference](inference.jsonl), a single BF16 model with width 256,
six layers and four heads alternated between the two attention paths. Each
sample averages 48 forward calls on a fixed synthetic batch with mixed
sequence lengths. With five samples per mode, median time fell from 820 to
745 µs at 64 frames, 546 to 509 µs at 32 and 470 to 450 µs at 16. Logits
and values matched exactly. No learner or simulation ran in this test.
The RDNA 4 kernel stages 16 keys and values in shared memory for up to 32
queries. It uses at most 16 KiB per block and keeps the original key order.
The prototype used the existing kernel for training and larger inference batches.

The [full training trials](attention-trials.jsonl) give a reason to defer
this version. In A1, B1, B2, A2 order, B included both retained changes
plus tiled inference. Actor inference averaged 2.878 → 2.667 s, collection
wait fell from 316 to 111 ms and PPO rose from 4.560 to 4.825 s. Throughput
was 19,056 → 18,843 decisions/s (−1.1%). Only B2 matched both reference
checkpoints. B1 first diverged on losses and gradient norm at update 10,509.
A follow-up trial, B3, first diverged at 10,505. B3 is excluded from the
paired timing comparison.

Replaying 10,509 from the saved 10,508 state with its pending rollout gave
the reference checkpoint with and without tiling. A separate stress test
matched the reference on 40,960 attention launches. The source of the
intermittent divergence remains unknown. The isolated speedup did not
justify keeping this additional kernel path.

## Alternatives tested

- On the same BF16 recipe, grouping all four actors with three persistent
  simulation workers reduced PPO time from 4.58 to 4.09 s. Collection wait
  rose from 0.12 to 1.05 s. Across the middle two updates of two four-update
  trials per build, throughput fell from 19,353 to 17,720 decisions/s. The
  checkpoint at 10,504 matched. Keep the paired actors.
- Eleven register-only BF16 projection layouts matched the reference but
  each took longer across the eight learner projections at 8,391 and 9,621
  rows. For BF16 weight gradients at 9,600 rows, contiguous output stores
  and next-tile prefetch together took 278 µs across four projections versus
  270 µs with the current layout. Keep the existing shared-memory kernels.
- A combined attention backward kernel saved a launch but took about 225 µs
  versus 174 µs for two passes on a mixed 528-frame sample. A tiled two-pass
  version reached about 158 µs. Defer the extra backward kernels until a
  full learner run justifies their complexity.
