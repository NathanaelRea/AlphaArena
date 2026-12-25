# STS2 training after the first merge

The [first comparison](README.md) measured the original trainer against paired
actors and pipelined learning. This follow-up measures additional changes on top
of that work. Both builds used paired actors, the same 640 MiB actor budget and
the same 1,792 MiB learner budget.

Throughput increased **11.4%** over a fresh control. The two optimized runs both
finished the measured work faster than either control. Learner time fell by
0.64 seconds per update, while the wait for collection rose by 0.03 seconds.

| Build | Trial 1, steps/s | Trial 2, steps/s | Combined steps/s | Mean PPO | Mean collection wait | Mean update |
|---|---:|---:|---:|---:|---:|---:|
| A · first merge, `a7f69b0` | 15,650 | 16,024 | 15,835 | 5.59 s | 0.30 s | 5.93 s |
| B · follow-up, `b323202` | 17,453 | 17,817 | 17,633 | 4.94 s | 0.34 s | 5.32 s |

Each build trained 1,501,232 fresh decisions over the measured windows. Actor
inference per job fell from 3.15 to 2.81 seconds. Simulation stayed near
1.45 seconds. These times overlap with PPO. Including startup and the last
update gives 15,310 and 17,064 steps/s. Using elapsed time between the first
and ninth metrics rows to include cleanup between updates gives 15,744 and
17,507 steps/s.

## Changes

- Sparse embeddings and their gradients reuse each feature lookup across eight
  channels. Widths that do not divide into groups of eight use the scalar path.
- RDNA 4 BF16 matrix kernels write contiguous vectors, reuse a larger reduction
  tile in shared memory and compute slot gradients in independent waves.
- Attention backpropagation reuses adjacent keys and prefetches the next row.
  Normalization reads multiple rows together, preserving the summation order.
- Inference reuses the same working space across all transformer layers. The
  specialized attention path skips the probability matrix when no backward pass
  will follow. Actor inference still computes the critic.
- Both CPU and parallel device embedding paths now respect the absence of frame
  tapes. Wide normalization kernels get distinct statistics buffers, including
  at model width 384.

## Reproduction and correctness

Use the [first comparison's setup](README.md#measurement) with the same fixed
curriculum and local simulator for both builds. These four ten-update trials
ran in order A1, B1, B2, A2 on the same RX 9070 XT and Ryzen 7 9800X3D, with
the long-running trainer stopped and parity jobs active. The native simulator
was held fixed across builds. Subsequent gameplay changes on the training
branch are outside this comparison. Shared-machine load varied between tests,
so compare the two builds within this set of trials.

From the [per-update data](round-two.jsonl), sum `fresh_steps` and divide by
the sum of `update_s` over versions 10,502 through 10,509 inclusive for each
build. All runs started at 10,500 and matched on non-timing metrics, device
batch counts, model and optimizer state, moving averages and random state.
There were no skipped minibatches, simulation errors, stale steps or discarded
steps. All four runs had the same [checkpoint hash](../../checkpoint_hash.py)
at 10,510 as the first comparison,
`6db147ca519b514db132474ac0c9185aab5212b7d238c0fdf3870df5343e06df`.

## Memory and alternative layouts

A separate sizing replay covered 99,262 decisions in 205 games. For groups of
up to 64 active games, peak transformer arena demand fell from 252.0 to
105.3 MiB and mean demand from 122.3 to 32.3 MiB. Three extra inference calls
due to splitting disappeared. The configured arena allocation stays fixed
unless the actor budget changes.

In two separate four-update runs with build B, reducing
`train.actor_device_memory_mb` from 640 to 384 reduced the measured increase
in peak GPU memory from 3,697 to 3,186 MiB. These figures use system-wide VRAM
sampled every 100 ms, subtracting the reading before each run. Training metrics
and final checkpoint state matched. Middle-window throughput was 19,022 versus
18,862 steps/s, too short a run to establish a speed difference. The default
remains 640 MiB for headroom on unseen game states.

A single process handling all four actor jobs reduced contention with PPO but
increased the wait for collection to about 1.1 seconds in a short trial. Two
processes each handling two jobs were faster overall. Doubling the learner
memory budget changed device batch boundaries and training results without a
speed gain. Neither change is enabled.

A separate experiment moved the host wait for loss statistics behind backward
kernel submission using a stream event. The mean over 16 alternating passes
per variant went from 179.5 to 177.8 ms for 8,192 decisions, with large changes
in load during the test. The small difference did not justify an extra event.
The implementation keeps the wait before reusing the device input buffers.
