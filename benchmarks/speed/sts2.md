# Timing Ironclad training

For fresh Ironclad A10 training, use [sts2.toml](sts2.toml). It loads the
[native Rust simulator](../sts2/README.md#build-and-run) in process and runs four
GPU actors with eight games each. Resets are immediate. GPU collection overlaps
PPO training. Build the [vendored simulator](../../games/sts2/UPSTREAM.md) separately
after preparing the pinned data files. The game installation is needed only for the .NET reference and live checks.

Keep [the grouped .NET config](sts2_grouped.toml) for grouped format-28 checkpoints
and [the original pilot config](sts2_dotnet.toml) for ungrouped ones. The Rust
observation schema differs, so start new weights when switching to Rust.

After building the CLI and simulator, run the [30-update Rust trial](sts2_rust_sustained.toml)
from the repository root. The harness checks the checkpoint and fails the run
on any discarded or stale steps. Use the middle rate over updates 3–29 to exclude
startup and the last update. These short trials measure throughput only.

```bash
python3 benchmarks/speed/sts2_harness.py run \
  --spec benchmarks/speed/sts2_rust_sustained.toml --baseline rust \
  --out-dir "runs/sts2-rust-long-$(date +%s)"
```

### Native measurements

On 22 December 2026, a Ryzen 7 9800X3D and RX 9070 XT ran the default Rust
configuration for 30 updates. Updates 3–29 accepted 925,522 fresh decisions in
134.69 seconds, or **6,872 decisions/s**. Including launch and shutdown, the
run accepted 1,027,964 decisions in 152.41 seconds (6,745/s). All 540 optimizer
steps completed. There were no errors, dropped games, truncations, discarded
steps, skipped updates or stale steps. The policy won none of the 13,413 games.

| Updates | Fresh decisions | Decisions/s | Decisions/game |
|---|---:|---:|---:|
| 3–11 | 304,826 | 6,914 | 60.2 |
| 12–20 | 307,683 | 6,914 | 84.3 |
| 21–29 | 313,013 | 6,790 | 109.9 |

A 24-second sample measured 3.69 GiB total proportional set size for the learner
and actors. The GPU averaged 96% busy. The .NET results below used more actors
and a different observation schema, so timings across these sessions cannot
isolate the cost of the simulator.

## Run the .NET reference

Use the checkout root on Linux with the research extra installed. The adapter needs the
local pilot files under `runs/sts2-pilot` or an equivalent directory named by
`AA_STS2_ROOT`. The required layout is `sdk/dotnet`, `iron/python/sts2env` from the
[AlphaDefect release](https://github.com/hmty-CHEN/AlphaDefect-Public/tree/51b6ccb),
and `preview/Sts2Headless/bin/Release/net9.0/Sts2Headless.dll` built for the user's
installed game. The local host supports a subset of observation format 28 on v0.111.1.
The game, external library, preview host and .NET runtime are outside this repository.

The [grouped configuration](sts2_grouped.toml) uses seven actor processes. Each actor starts
a Python adapter with 12 independent .NET game processes, for 84 concurrent games. Each
actor and the learner has its own GPU runtime. This is a short benchmark for an RX 9070 XT
with 16 GiB of VRAM and a host with 30 GiB of RAM. Other applications need headroom too.
On other GPU architectures use `--set model.bf16=false`. A smaller machine can run fewer
actors and environments. This changes the rollout, so keep counts fixed within a comparison.

From the repository root, build the trainer and run a single 12-update trial with the game
files available. The simulator uses the Python interpreter on `PATH` to import NumPy.

```bash
uv sync --locked --extra research
.venv/bin/aa build
.venv/bin/aa test-gpu -j 2
PATH="$PWD/.venv/bin:$PATH" OPENBLAS_NUM_THREADS=1 OMP_NUM_THREADS=1 \
  flock /tmp/aa-9070.lock target/release/alphaarena train benchmarks/speed/sts2_grouped.toml \
  --run-dir "runs/sts2-one-$(date +%s)"
```

The [matched comparison](sts2_grouped_sweep.toml) runs five trials. It changes one thing at
a time from the grouped BF16 configuration, then runs that configuration again. It measures
the effect of keeping every token, switching to FP32 and disabling actor/learner overlap.

```bash
export PATH="$PWD/.venv/bin:$PATH"
out="runs/sts2-speed-$(date +%s)"
python3 benchmarks/speed/sts2_harness.py run \
  --spec benchmarks/speed/sts2_grouped_sweep.toml --out-dir "$out" --baseline bf16
python3 benchmarks/speed/sts2_harness.py parity \
  "$out/bf16/checkpoints/latest.aa" "$out/bf16_repeat/checkpoints/latest.aa"
```

The [30-update trial](sts2_sustained.toml) holds the same grouped BF16 settings for
longer. Use updates 3–29 to estimate throughput while the actors and learner are both
active. Compare consecutive nine-update windows to see how throughput changes as the
policy starts playing longer games.

```bash
PATH="$PWD/.venv/bin:$PATH" python3 benchmarks/speed/sts2_harness.py run \
  --spec benchmarks/speed/sts2_sustained.toml --out-dir "runs/sts2-long-$(date +%s)" \
  --baseline sustained
```

The harness writes a JSON report, Markdown summary, logs, metrics and checkpoints.
It serializes runs on `/tmp/aa-9070.lock`, checks available memory and samples ROCm processes.
The monitor can flag unrelated processes registered with the compute driver. It cannot
detect every competing workload. The [original pilot](sts2_dotnet.toml) and its [four-run sweep](sts2_sweep.toml)
use five actors with 12 games each and eight updates, without token grouping or deferred resets.

## Measure CPU and memory pressure

On Linux, sample an active harness trial from another terminal. Use the learner PID from
the row with `alphaarena train` and the target run directory. Wait for the games to start
and leave enough updates for a stable sampling window.

```bash
ps -C alphaarena -o pid,pgid,args
read -r -p 'Learner PID > ' learner_pid
python3 benchmarks/speed/sts2_resources.py "$learner_pid" --seconds 24
```

The [sampler](sts2_resources.py) counts user and system CPU time by process group role,
including the .NET games, Python adapters, Mojo actors and learner. One logical CPU means
one second of scheduled CPU time per second of elapsed time. Proportional set size (PSS)
shares the cost of a memory mapping among the processes using it. The sampler reads PSS
once at the end to limit overhead. CPU utilization, Linux pressure stall information,
swap page counts, available RAM and device sensors are system-wide. A nonzero
`cpu_some` means that runnable tasks waited for CPU time. Use `memory_some`, available RAM
and page traffic to distinguish limited headroom from active memory stalls. GPU busy time
alone cannot identify a limit on arithmetic or memory bandwidth.

To test a smaller process count, add `"train.envs_per_actor=8"` to a trial's overrides,
keeping seven actors. This starts 56 games. It also changes inference batch sizes, game
assignment and trajectories, so compare throughput and memory separately.

## What grouping changes

The adapter's `--group` option adds public group and size columns. The network consumes
`record.group` only as a routing index. It averages embeddings after reference projections
for cards in each pile, equipped relics, a creature with its powers, counters and move previews,
and world state with the encounter pool. The count feature preserves multiplicity. Cards in
hand stay separate. A candidate's source or target always keeps its own contextual row, even
when it names a card in a pile. The model shares the resulting contextual vectors with the
original entity positions for the critic and action slots. Hidden columns never determine a
group. On 2,412 observations from 12 local replays, average input length fell from 58.17 to
18.80 rows including the state and step tokens. This changes model behavior and checkpoint
compatibility. Test playing strength independently before using it for long training runs.

With `--async-reset` the adapter sends reset requests to the corresponding game processes
and reads their replies when those observations are needed. A simulator error can therefore
surface on the next request for that game. `train.reset_overlap` lets the other games advance
a fixed number of turns before the first decision in a newly reset game. The queue drains
when all games are waiting. This can change the order of trajectories in a batch.

## What the numbers mean

- Count a decision once when it is accepted for PPO. Two training epochs process that data
  twice. The first two updates are excluded from warm timing for every variant. Compare
  `warm_elapsed_decisions_per_s` or divide fresh steps from update 3 onward by the difference
  between the final and second `elapsed_s`. For sustained work compare `middle_decisions_per_s`,
  which also excludes the final update. The 12-update sweep measures updates 3–11 this way.
  Check the wall time including startup too. The harness also reports mean input and transformer
  rows per training frame across full PPO passes.
- Inspect `errors`, `dropped_games`, `skipped`, `stale_steps`, `discarded_steps`, `epochs`,
  `lag_mean`, KL, entropy and value loss. Short runs can reveal numerical failures.
  Assess playing strength with held-out seeds after a substantial training budget.
- `t_ppo` includes the learner, optimizer and device waits. `t_collect` is the remaining
  time the learner spends waiting for the actors. With overlap, most of the work producing
  the next rollout runs during PPO. The last update has no subsequent rollout in flight.
  Report percentiles or repeat a longer run before projecting a sustained rate.
- `actor_timing.sim` and `actor_timing.infer` are means of elapsed actor times, including
  waits. `slowest_job` reflects the last actor to finish. Adding the means to PPO double
  counts parallel work. Use the synchronous run to measure collection and learning separately.
- GPU loss keeps the logits, values and their derivatives on the device for eligible models.
  It uses one thread per decision and transfers five statistics per decision. Scalar reductions
  use the original sample order. PPO preparation, advantage calculation, sampling, simulation,
  schema processing, norm finalization and checkpoint publication still use the host.

## Local measurements

These earlier measurements used the grouped .NET configuration.

On 22 December 2026, the Ryzen 7 9800X3D and RX 9070 XT processed 1,104,732 fresh
decisions in 247.83 seconds including startup and shutdown. The 30-update run had
570 optimizer steps, no simulator errors, discarded games, skipped updates or stale
steps. The first batch used the current policy and subsequent batches lagged one
version. The starting policy was random. The agent won none of the 14,320 games.

| Updates with concurrent collection | Fresh decisions | Decisions/s | Decisions/game | Slowest actor µs/decision | PPO µs/decision |
|---|---:|---:|---:|---:|---:|
| 3–11 | 322,656 | 4,632 | 60.9 | 204 | 161 |
| 12–20 | 332,541 | 5,123 | 87.0 | 184 | 164 |
| 21–29 | 342,013 | 5,257 | 105.9 | 178 | 165 |
| 3–29 | 997,210 | 4,995 | 80.7 | 189 | 163 |

Nineteen of the 27 updates reached 5,000/s. Including the final update raised the
warm rate to 5,042/s. During updates 3–29, the average actor spent 118 µs per
decision on the game, adapter and IPC and 62 µs on inference. The learner waited
35 µs per decision for collection. Removing just that wait at fixed learner speed
would give about 6,050/s. The two sides share the GPU, so speeding one up can change
the timing of the other.

In the 12-update sweep, grouped BF16 reached 4,709 and 4,812/s over updates 3–11
(4,760/s pooled). Changing only the precision to FP32 gave 3,913/s. Retaining all
tokens gave 3,316/s. Running the actor and learner sequentially gave 3,224/s.
Grouping reduced the mean transformer input from about 51 rows to 16. It changes
the model, and overlapping updates changes the behavior policy.

The two BF16 trials matched through update 8 and showed a small difference in PPO
metrics at update 9. The first different fresh step count appeared at update 11.
Both checkpoints completed 216 optimizer steps. The maximum absolute parameter
difference was 0.000317 and the relative L2 difference was 0.000213. Identical
configuration and seeds alone did not guarantee bitwise repeatability here.

During a 24-second sample late in the 30-update run, the CPU averaged 82% busy and the
GPU averaged 82% busy. The games took 7.6 logical CPUs and 14.7 GiB of PSS. The
seven Python adapters together took 0.48 logical CPUs and 119 MiB of PSS. System
memory availability averaged 4.8 GiB, with no swap-outs. This measures a particular
workload and game length. Longer games may change both memory use and throughput.

For a matched resource comparison, two 12-update jobs were sampled for 24 seconds
after update 5. With 12 games per actor the games used 14.5 GiB and system CPU
use averaged 83%. With eight games per actor the games used 9.9 GiB and CPU use
averaged 82%. Throughput fell from 4,812 to 4,240/s over updates 3–11. Fewer
games conserved RAM but provided little extra CPU headroom in this sample.

## Test the simulator and learner separately

The adapter can record the binary exchanges with each actor. `--verify` runs the
games again and compares the simulator replies byte for byte. `--replay` reads the
replies without launching any games. Both check the requests, including every
chosen action, and stop on the first mismatch. The recordings are local test
fixtures containing observations, including private critic data. Keep them out of
source control. Ten updates here used about 2.2 GiB.

Run these commands from the repository root with the same dependencies as above.
Each recording needs a fresh directory. Keep the seed, model, actor, environment,
reset and update settings fixed. Compare the final counts too, since replaying a
shorter run checks only a prefix.

```bash
export PATH="$PWD/.venv/bin:$PATH" OPENBLAS_NUM_THREADS=1 OMP_NUM_THREADS=1
out="$PWD/runs/sts2-trace-$(date +%s)"
for mode in record verify replay; do
  cmd="[\"python3\",\"$PWD/benchmarks/speed/sts2_adapter.py\",\"--group\",\"--async-reset\",\"--$mode\",\"$out/streams\"]"
  flock /tmp/aa-9070.lock target/release/alphaarena train benchmarks/speed/sts2_grouped.toml \
    --run-dir "$out/$mode" --set train.total_updates=10 --set simulator.command="$cmd" || break
done
python3 benchmarks/speed/sts2_harness.py parity \
  "$out/record/checkpoints/latest.aa" "$out/replay/checkpoints/latest.aa"
```

One ten-update recording reproduced all 356,217 decisions and all learned
parameters at each checkpoint on playback. Replaying the 502 games of update 9
separately in fresh game processes reproduced all 36,165 packed observations.
These checks cover the recorded sample. The original divergent run had no trace.

Across the same 250,030 decisions in updates 3–9, the 84-game repeat reached
4,739/s and two playbacks reached 5,352 and 5,505/s (13–16% higher). Both playbacks
used all 16 CPU threads and produced the same final learned parameters as the
capture. CPU utilization fell from 83% to about 66%. The simulation and IPC time
fell from 132 to 3 µs per decision, while inference rose from 60 to 103–104 µs and
PPO rose from 156 to 169–174 µs. Both sides still share the GPU. Playback measures
how the current pipeline responds to cheap observations. It cannot predict the
speed or fidelity of an alternative rules engine.

## Workload and comparison limits

Both variants have width 256, six layers, four heads and a 1,024-wide feed-forward block.
The original has 8,956,421 parameters. The grouped version adds 256 for the count feature.
The adapter plays full Ironclad A10 runs with the repetition cut, an eight-turn
stall rule, selected action previews, two private critic columns and a terminal floor bonus.
The host counts combat wins over its entire lifetime. The adapter subtracts the count at each
reset and rejects future-content records. Replaying the same 12 games through decision 200
matched all 2,412 observations across two resets, including the initial frames.

[AlphaDefect, Algorithm 1 and Table 1](https://arxiv.org/html/2611.31076v2#S2.T1) describe
two PPO epochs, a changing batch schedule, 32 CPU threads and 162 engines on the 3090,
then 336 on the 4090 from update 24,280. Half the engines played combat practice.
The paper used game v0.113.1, a different policy and value setup, auxiliary losses, Adam
plus Muon, and a second encoder pass late in training. The authors' elapsed days include
pauses. Their aggregate decisions per second cannot isolate the difference between GPUs.

The [authors' Rust experiment](https://arxiv.org/html/2611.31076v2#S4) sped up combat
simulation by 30–50×. They withdrew that engine after finding rule discrepancies
in real Act 3 boss positions. Test complete trajectories and late-game decisions
before trusting a different implementation for training.

The authors' [plotting script](https://github.com/hmty-CHEN/AlphaDefect-Public/blob/51b6ccb/paper/scripts/make_learning_curves.py)
ends the Ironclad curve at update 24,782. The [released log](https://github.com/hmty-CHEN/AlphaDefect-Public/blob/51b6ccb/paper/data/curves_v0113_raw.json)
continues beyond it. From update 1 to 24,782, the elapsed time was 72.766 hours for an
increase of 1,370,993,503 decisions, giving 5,234/s. The count reached 1,305,080,080
at update 24,279, about 95.2% of the paper's budget.

For the full 1,371,026,272 decisions, divide the count by sustained fresh decisions/s
and then by 3,600 to estimate hours. At 5,000/s this is 76.2 hours before downtime.
Both PPO epochs are already included in the measured rate. This estimate assumes that
throughput holds as game length, observations and the policy change.
