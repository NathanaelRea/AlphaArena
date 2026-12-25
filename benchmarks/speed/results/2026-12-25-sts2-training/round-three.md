# STS2 paired actor prefetch and transformer memory traffic

The new build trained **19,036 fresh decisions/s**, up **7.7%** from 17,681
for a fresh control using the [second round](round-two.md) of optimizations.
The largest improvement came from the handoff between actors and learner.
Average time waiting for collection fell from 315 to 33 ms per update, about
three quarters of the 378 ms saved. This includes any time the actors still
needed to finish their games. Simulation also ran faster in the middle trials,
so the timing difference cannot be attributed entirely to prefetching.

| Build | Trial 1, steps/s | Trial 2, steps/s | Mean PPO | Mean collection wait | Mean update |
|---|---:|---:|---:|---:|---:|
| A · `540d08a` | 17,769 | 17,594 | 4.956 s | 315 ms | 5.307 s |
| B · `8cc99a1` | 18,935 | 19,138 | 4.859 s | 33 ms | 4.929 s |

Both builds processed 1,501,232 fresh decisions across the two measured
windows. Throughput is the sum of `fresh_steps` divided by the sum of
`update_s` over updates 2 through 9. Including the initial collection and
last update gives 16,998 and 18,309 steps/s. Measuring from the first to
the ninth metrics timestamp to include time between updates gives 17,563
and 18,887 steps/s.

## Where the time went

Each update consumes the previous rollouts, dispatches the next jobs, and runs
PPO while those games play. Four logical actors still run in two processes.
The learner used to leave completed actors blocked on their reply pipes until
PPO finished, then read and decode the replies in order. Now each pair can send
both replies into its own inbox during PPO. The learner joins the readers and
merges the results in dispatch order. Only one job per pair can be in flight.
If it cannot start a reader, it receives synchronously. A local socket lets
the learner wake a blocked reader during shutdown.

The model now checks the memory required for groups of frames, then bisects
the first group that exceeds the budget. Short initial probes limit scanning
when only a few frames fit. The GPU keeps normalized inputs in BF16 when both
the projection and its weight gradient already round to that format. The
values used by normalization backward and the reductions retain FP32 precision.
Grouped token operations share work with pooling and reference projections.
The implementation keeps the existing arena reservations and split points.

## Memory tradeoff

The learner can hold incoming trajectories while still processing the previous
batch. In a separate pair of four-update runs, peak learner resident memory
rose from 1,793 to 2,101 MiB. These high-water marks come from `VmHWM` sampled
every 50 ms on the learner process. They exclude worker processes. The increase
in system-wide GPU memory above the pre-run reading was 3,698 and 3,700 MiB,
respectively. Both runs matched the four-update reference checkpoint.

Peak RAM depends on how many replies arrive before PPO finishes. In the first
ten-update pair, the highest sampled learner RSS was 1,862 and 2,431 MiB. The
sampler missed the second optimized run, so the four-update memory comparison
above is separate from all throughput figures.

## Experiments left out

- Directly moving batches from actor threads inside the learner gave about
  the same throughput as prefetching replies in short tests. Keeping the actors
  separate preserves their process isolation and independent GPU memory caps.
- Overlapping host staging with the entire forward and backward passes by
  alternating pinned buffers produced the reference checkpoint but gave no
  speed advantage in a four-update run. The learner still waits before it
  overwrites device inputs.
- A narrower gradient buffer for the first feed-forward projection needed
  separate FP32 partial sums for its bias. Three affected operations took
  roughly 6% less time in isolation. Their share of the update was too small
  to justify another specialized path for one matrix shape.

## Validation

The [per-update measurements](round-three.jsonl) include all four trials.
Use the [same checkpoint, curriculum and setup](README.md#measurement) as in
the first comparison. Both builds use paired actors. Each trial starts from
version 10,500 without pending rollouts and ends at 10,510. The simulator is
the same local build in all trials, excluding later gameplay changes on the
training branch. The main trainer remained stopped. The independent parity
runners continued and machine load varied during the experiment.

The planner test compares against a linear walk over frames at six budgets
for training, policy inference and policy-plus-value inference. GPU checks
cover normalization widths through 512, grouped tokens, gradients and the
optimizer. The reader tests cover worker errors, empty error messages and
abandoning a partial reply. Overlap and resume checks compare the logical
trajectories and non-timing metrics.

All four runs matched on non-timing metrics including learner device batch
counts. No simulation errors, stale steps, discarded steps or skipped
minibatches were reported. The [checkpoint comparison](../../checkpoint_hash.py)
matched the weights, moving averages, optimizer, random state and normalized
metadata. The final state hash was
`6db147ca519b514db132474ac0c9185aab5212b7d238c0fdf3870df5343e06df`
in every trial.
