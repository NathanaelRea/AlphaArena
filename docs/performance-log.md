# Performance log

Record experiments that changed a performance decision, including approaches
that regressed, broke correctness or showed too little benefit to keep.

## 2026-12-25 · GPU critic and FP32 training

The [measurements and reproduction instructions](../benchmarks/speed/results/2026-12-25-mojo-training/README.md)
compare `e7b90d2` with the GPU value head and matrix kernels in this change
on the Ryzen 7 9800X3D and Radeon RX 9070 XT.

- **Private categories.** Projecting each label once per device batch kept
  the critic and PPO loss on the GPU. End-to-end throughput rose
  7.06× on Deckbuilder and 8.52× on Solitaire. The path requires
  `model.gpu_value` and supports up to 64 labels across private fields.
  The CPU path remains available. GPU pooling changes floating-point
  rounding on the newly supported schemas.
- **FP32 projections.** Prefetching inputs and choosing tiles by output
  volume improved fixed-rollout PPO throughput by about 15% at widths
  64 and 128. All four replay workloads preserved checkpoint bytes.
- **Resumed BF16 training.** Both candidate runs and both controls
  matched checkpoint 10,510. Throughput changed from 19,056 to 19,491
  decisions/s (+2.3%). Load varied enough to make that gain uncertain.
- **Deferred.** Tiled attention sped up isolated actor inference, but
  two of three integrated trials diverged and the first pair gave no
  end-to-end gain. The cause remains unresolved. The final build keeps
  the existing attention kernel. Grouping four actors also increased
  collection wait. See the [experiment notes](../benchmarks/speed/results/2026-12-25-mojo-training/README.md#alternatives-tested)
  for the remaining BF16 and actor tests.

## 2026-12-25 · STS2 training on the Radeon RX 9070 XT

The [all-character recipe](../benchmarks/sts2/train.toml) ran on a Ryzen 7
9800X3D with four logical actors, 32 games per actor, two PPO epochs and
8,192 decisions per minibatch. Each comparison used a fixed simulator and
curriculum, resumed from checkpoint 10,500 and ran ten updates per trial
in A1, B1, B2, A2 order. Parity jobs stayed active. Test compilation also
overlapped the first control in round one.

### Changes retained

Rates are fresh decisions per second. Divide total `fresh_steps` by total
`update_s` across updates 2–9 of both trials for each build. This excludes
startup and the last update, when collection no longer overlaps PPO. Each
round used a fresh control. Compare within rows because machine load varied.

| Round and evidence | Control | Candidate | Decisions/s | Gain | Main change |
|---|---|---|---:|---:|---|
| [1 · Learner and actors](../benchmarks/speed/results/2026-12-25-sts2-training/README.md) | `c7a54ff` | `6ee1893` | 11,327 → 16,867 | +48.9% | Stage the next input during backpropagation, reuse BF16 activations and share inference across actor pairs. |
| [2 · Kernels and scratch space](../benchmarks/speed/results/2026-12-25-sts2-training/round-two.md) | `a7f69b0` | `b323202` | 15,835 → 17,633 | +11.4% | Vectorize sparse features, improve matrix and attention kernels, and reuse one layer of inference scratch. |
| [3 · Rollout handoff](../benchmarks/speed/results/2026-12-25-sts2-training/round-three.md) | `540d08a` | `8cc99a1` | 17,681 → 19,036 | +7.7% | Decode replies during PPO, probe batch capacity in groups and reduce transformer memory traffic. |

All 12 trials matched on non-timing metrics and final checkpoint state at
version 10,510. The [measurement procedure and hashes](../benchmarks/speed/results/2026-12-25-sts2-training/README.md#measurement)
and per-update data for [round one](../benchmarks/speed/results/2026-12-25-sts2-training/updates.jsonl),
[round two](../benchmarks/speed/results/2026-12-25-sts2-training/round-two.jsonl)
and [round three](../benchmarks/speed/results/2026-12-25-sts2-training/round-three.jsonl)
are available for reanalysis.

### Tradeoffs

- **Actor memory.** Across 99,262 replayed decisions, peak scratch demand for
  up to 64 games fell from 252 to 105 MiB. The arena remains preallocated.
  Lowering `train.actor_device_memory_mb` from 640 to 384 saved about 511 MiB
  of GPU memory across two processes in a four-update test. Keep 640 as the
  default for headroom on unseen states.
- **Prefetch.** Average collection wait fell from 315 to 33 ms per update.
  The actors also simulated games faster in the candidate trials. Incoming
  trajectories can coexist with the previous batch, raising peak learner RAM
  by 308 MiB in a four-update pair and 569 MiB in the first ten-update pair.
  GPU memory use was essentially unchanged.

### Experiments rejected or deferred

| Round | Experiment | Result and decision |
|---|---|---|
| 1 | Upload new inputs while backpropagation still uses the device arena | Some checkpoints diverged. Keep the synchronization before overwriting inputs. The precise cause remains unresolved. |
| 2 | Put all four actors in one process | PPO finished sooner, but collection wait rose to about 1.1 s per update. Keep two processes. |
| 2 | Double the learner memory budget | Device batch boundaries and training results changed without a throughput gain. Keep 1,792 MiB for this recipe. |
| 2 | Use a GPU event to delay the loss-statistics wait | An isolated pass fell from 179.5 to 177.8 ms under variable load. The evidence was too weak to justify another synchronization path. |
| 3 | Move actor threads into the learner | Short trials matched the speed of asynchronous replies. Keep process isolation and separate GPU budgets. |
| 3 | Alternate pinned host buffers across entire forward and backward passes | The checkpoint matched, but a four-update trial showed no speed advantage. Keep the simpler staging schedule. |
| 3 | Compress feed-forward gradients and save separate FP32 bias sums | Three operations took about 6% less time in isolation. Defer the shape-specific code until a full training run justifies it. |

## Adding an experiment

Add a dated entry with the workload, hardware, control and candidate revisions,
what changed, and the decision. Link the recipe and raw measurements. Record
the timing window, run order, competing load, memory costs and correctness
checks. Distinguish isolated kernel timings from end-to-end throughput. For a
rejected approach, note what failed or what evidence would justify revisiting it.
