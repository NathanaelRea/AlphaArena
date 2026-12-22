# Where training time goes, and what a GPU could buy, 21 December 2026

In all eight games with a network of d_model 96 or more, 74–87% of an update's wall time is the
learner's forward and backward passes and another 10–15% is the actors' forward passes. So the
model is the cost, and a GPU is the right idea, provided it takes a whole minibatch per call.

**The GPU measurements in this note are of the old per-frame offload** (commit d8d2407), which
sent each frame's dense layers to the device one at a time. `perf/gpu-training` replaced it with
a batched engine. Its numbers and the device to use per game are in
[gpu-training.md](gpu-training.md): about 3x on Hextrade and Catanatron, 1.2–1.7x on the
mid-sized board games, a tie or a loss on the small ones. This note keeps the old-path numbers as
the record of why it was replaced. The time split, the thread scaling and the ceiling analysis do
not depend on the GPU path.

- **Learner.** Forward and backward over each minibatch take 74–87% of an update at
  `train.epochs=2` and 83–93% at `epochs=4` for the d_model ≥ 96 games. The backward pass costs
  about 1.8 times the forward pass.
- **Actors.** Model inference is 10–15% of an update at `epochs=2`. The game engine is under 2%
  for the Rust games (6.9% for chess, whose reference seats run Stockfish) and 4–10% for the
  Python board games. Only the three tiny card games (Kuhn
  poker, Leduc poker, blackjack) are engine-bound (44–68%), and their updates take 0.1–0.2 s.
- **CPU ceiling.** The CPU is at its limit. Eight threads give 4.9–7.0 times one thread; sixteen
  give 4.0–8.7 times, and on chess, Solitaire and Hextrade sixteen threads are slower than eight.
- **Old GPU path.** `train.device=gpu` made the learner 7x (Hextrade, Catanatron) to 157x
  (blackjack) slower per sample, and `train.actor_device=gpu` did not use the GPU for collection
  at all. Neither is true of the batched engine.
- **Ceiling.** Plain batched kernels were estimated to tie the CPU on most games and reach
  1.5–1.9x on Hextrade and Catanatron; kernels four times better, 3–7x. The batched engine
  measured between the two ([comparison](#estimates-against-the-batched-engine)).
- **GPU memory.** The Mojo runtime reserves about 14.6 GB of the card's 16 GB for every process
  that opens the GPU, whatever the model size. The batched engine caps this with
  `train.device_memory_mb` and `train.actor_device_memory_mb`.

## Setup

- Ryzen 7 9800X3D (8 cores, 16 threads), 31 GB, RX 9070 XT (16 GB, also driving the desktop).
  Measured on d8d2407, before the batched GPU engine. The branch has since been rebased onto
  `perf/gpu-training`; nothing was measured again. CPU training there gives the same bits as
  before, so the CPU numbers describe the same computation.
- Each game's shipped config, `eval.background=false`, CPU, all 16 threads unless stated. Chess
  used Stockfish 17.1 for its reference seats, as its config does.
- Each number is the median of three runs with the range in brackets, unless the table says one
  run. A run trains
  two updates and reports the second; Solitaire, Hextrade and Catanatron train one. Runs took a
  machine-wide lock, but other agents' builds outside the lock overlapped some of them, so treat
  differences under about 10% as noise.
- The split comes from two records added to `metrics.jsonl`: `actor_timing` (simulator calls,
  lookahead hints, inference and the whole job, per actor) and `ppo_timing` (prepare, gradient,
  merge, optimizer, and thread-seconds in the forward and backward passes). They are timers only:
  two Connect Four updates give the same weights, optimizer state and metrics as
  `perf/gpu-training` without them, on the CPU and on the GPU
  (`benchmarks/speed/checkpoint_hash.py`). With `train.device=gpu`, `ppo_timing.device` is true
  and the forward and backward entries are wall seconds of the batched passes.
- Harnesses: `benchmarks/speed/profile.py` (the split, thread scaling, GPU runs) with the binary
  from `uv run aa build`; `benchmarks/speed/model_sweep.py` with `uv run aa model-speed`
  (per-frame model time by width); and `uv run aa gpu-ceiling`, which builds
  `benchmarks/speed/gpu_ceiling.mojo` (a batched dense layer and transformer layer on the GPU).
  Run today, `profile.py` and `model_sweep.py` measure the batched engine on their GPU rows, not
  the path recorded here.
- Raw rows: `benchmarks/speed/results/2026-12-21-device-profile/`.

## Where an update's time goes

Share of the update's wall time, in percent. "Other collection" is the rest of the actors' job
plus sending the batch to the learner. "Rest" is advantage preparation, the moving average and
writing the checkpoint. The model column is d_model x layers.

`train.epochs=2` (the default):

| game | model | update s | engine | actor inference | other collection | learner forward | learner backward | optimizer | rest | decisions trained |
|---|---|---|---|---|---|---|---|---|---|---|
| tic_tac_toe | 48x2 | 0.07 (0.07-0.07) | 7.5 | 17.7 | 7.5 | 23.0 | 33.0 | 8.3 | 2.9 | 2187 |
| connect_four | 96x3 | 1.77 (1.74-1.80) | 0.8 | 14.9 | 2.0 | 28.5 | 50.3 | 3.0 | 0.4 | 10148 |
| kuhn_poker | 32x1 | 0.08 (0.07-0.08) | 63.0 | 5.0 | 5.7 | 9.0 | 9.7 | 2.5 | 4.9 | 2081 |
| leduc_poker | 64x2 | 0.21 (0.21-0.21) | 43.9 | 7.1 | 4.3 | 13.8 | 19.6 | 8.9 | 2.4 | 4177 |
| blackjack | 32x1 | 0.13 (0.13-0.13) | 68.4 | 5.2 | 4.4 | 8.4 | 9.7 | 2.6 | 1.2 | 4109 |
| checkers | 128x3 | 4.94 (4.69-5.01) | 10.0 | 11.6 | 1.3 | 26.1 | 48.3 | 2.5 | 0.1 | 20084 |
| othello | 128x3 | 5.65 (5.40-6.07) | 6.4 | 11.3 | 1.0 | 27.5 | 52.5 | 1.2 | 0.1 | 11823 |
| chess | 128x4 | 6.55 (6.51-6.59) | 6.9 | 10.5 | 2.9 | 26.9 | 49.6 | 3.2 | 0.1 | 28632 |
| deckbuilder | 128x3 | 4.55 (4.43-4.59) | 1.4 | 12.1 | 3.1 | 28.8 | 51.1 | 3.0 | 0.2 | 35428 |
| solitaire | 128x3 | 34.25 (34.19-34.64) | 0.5 | 10.5 | 1.6 | 30.7 | 56.1 | 0.6 | 0.0 | 61327 |
| hextrade | 128x3 | 137.46 (136.97-138.23) | 0.4 | 13.3 | 0.8 | 38.7 | 46.6 | 0.2 | 0.0 | 58900 |
| catanatron | 128x3 | 261.04 (260.46-261.34) | 4.1 | 10.2 | 2.4 | 32.5 | 50.6 | 0.2 | 0.0 | 128176 |

`train.epochs=4`:

| game | model | runs | update s | engine | actor inference | other collection | learner forward | learner backward | optimizer | rest | decisions trained |
|---|---|---|---|---|---|---|---|---|---|---|---|
| tic_tac_toe | 48x2 | 3 | 0.13 (0.11-0.13) | 4.2 | 12.0 | 4.8 | 28.1 | 39.4 | 8.9 | 1.8 | 2178 |
| connect_four | 96x3 | 3 | 3.35 (3.33-3.38) | 0.4 | 8.0 | 1.2 | 31.4 | 55.6 | 3.2 | 0.2 | 10239 |
| kuhn_poker | 32x1 | 3 | 0.09 (0.09-0.09) | 51.7 | 3.9 | 4.6 | 14.9 | 16.0 | 4.4 | 4.4 | 2079 |
| leduc_poker | 64x2 | 3 | 0.29 (0.29-0.29) | 30.7 | 5.6 | 2.9 | 18.9 | 26.8 | 12.7 | 1.7 | 4199 |
| blackjack | 32x1 | 3 | 0.15 (0.15-0.15) | 57.0 | 2.6 | 3.7 | 14.5 | 16.7 | 4.5 | 1.1 | 4108 |
| checkers | 128x3 | 3 | 8.44 (7.83-9.13) | 6.1 | 7.1 | 1.0 | 29.0 | 54.1 | 2.9 | 0.1 | 20160 |
| othello | 128x3 | 3 | 9.22 (9.18-9.23) | 3.5 | 6.7 | 0.7 | 29.9 | 57.6 | 1.6 | 0.1 | 11822 |
| chess | 128x4 | 3 | 10.50 (10.39-10.56) | 4.2 | 6.1 | 1.9 | 29.6 | 54.2 | 4.0 | 0.1 | 28027 |
| deckbuilder | 128x3 | 3 | 7.82 (7.80-7.86) | 0.7 | 6.9 | 1.7 | 31.3 | 55.7 | 3.5 | 0.1 | 35511 |
| solitaire | 128x3 | 3 | 70.74 (69.16-78.88) | 0.3 | 5.2 | 0.9 | 32.2 | 60.7 | 0.6 | 0.0 | 61327 |
| hextrade | 128x3 | 1 | 260.81 | 0.2 | 7.2 | 0.4 | 37.5 | 54.4 | 0.3 | 0.0 | 58900 |
| catanatron | 128x3 | 1 | 502.57 | 2.5 | 6.2 | 1.3 | 34.7 | 55.1 | 0.3 | 0.0 | 128176 |

Collection does not change with the epoch count and the learner's time doubles, so at four epochs
the learner is 83–93% of the update for the larger games and actor inference falls to 5–8%.
Hextrade and Catanatron ran once at four epochs, because one run takes 4 to 9 minutes.

Lookahead hints are off in every shipped config, so they cost nothing here. An update collects
whole games, so it often trains on more decisions than `steps_per_update` asks for: Solitaire
trains on about 61,000 and Catanatron on about 128,000 where the config says 16,384.

### Evaluation

The background evaluator is a separate, low-priority process on one thread. It does not block
updates; it competes for one of the 16 threads while it runs.

| game | games per evaluation | every N updates | one evaluation, s | updates between evaluations, s | evaluator busy |
|---|---|---|---|---|---|
| tic_tac_toe | 300 | 5 | 0.06 (0.06-0.06) | 0.3 | 18% |
| connect_four | 500 | 5 | 1.12 (1.12-1.12) | 8.8 | 13% |
| kuhn_poker | 2000 | 10 | 0.40 (0.39-0.40) | 0.8 | 50% |
| leduc_poker | 4000 | 20 | 3.32 (3.26-3.42) | 4.1 | 81% |
| blackjack | 4000 | 10 | 0.23 (0.23-0.24) | 1.3 | 18% |
| checkers | 200 | 25 | 4.11 (4.10-4.13) | 123.6 | 3% |
| othello | 200 | 25 | 6.47 (6.42-6.49) | 141.3 | 5% |
| chess | 200 | 10 | 4.38 (4.35-4.38) | 65.5 | 7% |
| deckbuilder | 500 | 50 | 4.48 (4.45-4.49) | 227.6 | 2% |
| solitaire | 500 | 10 | 26.39 (26.29-26.76) | 342.5 | 8% |
| hextrade | 600 | 10 | 136.61 (136.11-140.86) | 1374.6 | 10% |
| catanatron | 200 | 25 | 201.17 (201.00-209.28) | 6526.1 | 3% |

"Evaluator busy" is one evaluation's time on an idle machine over the time between evaluations.
At 100% the evaluator never finishes before the next one is due, and due evaluations are skipped
while one is still running. Each evaluation here followed a single update, so the
players are near random and a trained player's games may be longer or shorter. Even Leduc poker,
the busiest, costs at most one of the 16 threads.

### Cost per decision

| game | tokens | learner µs per sample, wall | learner thread-µs per sample | actor inference µs per decision, wall | engine µs per env step |
|---|---|---|---|---|---|
| tic_tac_toe | 10 | 9 | 95 | 4.4 | 1.7 |
| connect_four | 43 | 69 | 992 | 21.0 | 1.1 |
| kuhn_poker | 3 | 3 | 24 | 1.4 | 17.2 |
| leduc_poker | 4 | 8 | 75 | 2.6 | 16.5 |
| blackjack | 3 | 3 | 23 | 1.6 | 21.7 |
| checkers | 33 | 93 | 1266 | 22.4 | 18.6 |
| othello | 65 | 193 | 2765 | 40.2 | 22.1 |
| chess | 19 | 87 | 1260 | 19.7 | 13.0 |
| deckbuilder | 15 | 52 | 745 | 15.7 | 1.8 |
| solitaire | 66 | 243 | 3837 | 58.7 | 2.8 |
| hextrade | 167 | 995 | 15804 | 211.4 | 6.0 |
| catanatron | 160 | 846 | 13246 | 151.9 | 61.6 |

"Learner µs per sample, wall" is the gradient's wall time divided by samples times epochs, with
16 threads. It is the number a GPU learner has to beat per sample, transfers included. Tokens are
the mean entity rows per frame in random play.

## CPU thread scaling

`train.learner_threads` set to the thread count and `train.actor_threads` to a quarter of it (the
four actors together use as many threads as the learner). Solitaire and Hextrade ran a reduced
batch (`envs_per_actor=2`, `steps_per_update=512`), which leaves the cost per sample unchanged.

| game | threads | update s | learner µs per sample | speedup over one thread | thread-µs per sample |
|---|---|---|---|---|---|
| connect_four | 2 | 6.61 (6.42-7.10) | 288 | 2.0x (est.) | 572 |
| connect_four | 4 | 3.58 (3.57-3.58) | 143 | 4.0x (est.) | 564 |
| connect_four | 8 | 2.10 (2.10-2.17) | 82 | 7.0x (est.) | 605 |
| connect_four | 16 | 1.71 (1.70-1.74) | 66 | 8.7x (est.) | 995 |
| othello | 2 | 15.99 (15.98-15.99) | 599 | 2.0x (est.) | 1194 |
| othello | 4 | 9.09 (9.08-9.12) | 307 | 3.9x (est.) | 1223 |
| othello | 8 | 5.48 (5.26-5.52) | 177 | 6.8x (est.) | 1374 |
| othello | 16 | 5.19 (5.15-5.31) | 173 | 6.9x (est.) | 2627 |
| chess | 2 | 16.39 (16.36-17.65) | 249 | 2.0x (est.) | 493 |
| chess | 4 | 9.59 (9.57-9.61) | 130 | 3.8x (est.) | 509 |
| chess | 8 | 5.85 (5.73-5.94) | 74 | 6.7x (est.) | 559 |
| chess | 16 | 6.28 (6.24-6.29) | 83 | 6.0x (est.) | 1221 |
| solitaire (small batch) | 1 | 5.75 (5.75-5.76) | 1509 | 1.0x | 1509 |
| solitaire (small batch) | 2 | 3.12 (3.10-3.14) | 775 | 1.9x | 1541 |
| solitaire (small batch) | 4 | 1.75 (1.74-1.75) | 393 | 3.8x | 1564 |
| solitaire (small batch) | 8 | 1.00 (0.99-1.01) | 217 | 6.9x | 1707 |
| solitaire (small batch) | 16 | 1.15 (1.14-1.16) | 260 | 5.8x | 3936 |
| hextrade (small batch) | 1 | 14.68 (14.65-14.71) | 3871 | 1.0x | 3870 |
| hextrade (small batch) | 2 | 8.38 (8.33-8.52) | 1993 | 1.9x | 3982 |
| hextrade (small batch) | 4 | 5.32 (5.29-5.33) | 1086 | 3.6x | 4323 |
| hextrade (small batch) | 8 | 3.76 (3.74-3.79) | 787 | 4.9x | 6247 |
| hextrade (small batch) | 16 | 4.43 (4.40-4.44) | 979 | 4.0x | 15293 |

"(est.)" assumes two threads are twice one, which the Solitaire and Hextrade rows support.

- Scaling is near linear to four threads and 6.7–7.0x at eight, one per core, except Hextrade
  (4.9x), whose thread time per sample already rises 60% at eight threads.
- The second thread on each core adds little or hurts: 8.7x on Connect Four, 6.9x on Othello, and
  a loss on chess (−11%), Solitaire (−17%) and Hextrade (−20%) in learner speed.
- The CPU has no headroom left beyond that: the best measured point is about 7x one thread.

Eight learner threads with the actors left at their default four threads each:

| game | update s, 16 learner threads | update s, 8 learner threads | learner µs per sample, 16 | 8 | change in update time |
|---|---|---|---|---|---|
| connect_four | 1.77 (1.74-1.80) | 1.96 (1.89-1.98) | 69 | 78 | +11% |
| checkers | 4.94 (4.69-5.01) | 6.51 (6.03-8.87) | 93 | 130 | +32% (noisy) |
| deckbuilder | 4.55 (4.43-4.59) | 4.61 (4.52-5.91) | 52 | 52 | +1% |
| chess | 6.55 (6.51-6.59) | 5.97 (5.67-7.24) | 87 | 78 | −9% |
| othello | 5.65 (5.40-6.07) | 4.99 (4.90-5.10) | 193 | 166 | −12% |
| solitaire (small batch) | 1.15 (1.14-1.16) | 0.99 (0.97-1.01) | 260 | 216 | −14% |
| hextrade (small batch) | 4.43 (4.40-4.44) | 3.82 (3.75-3.87) | 979 | 785 | −14% |

Eight learner threads help the games with the most work per sample and hurt the lightest ones.

## The old per-frame GPU path

These are measurements of the GPU path at d8d2407, which `perf/gpu-training` replaced. For the
batched engine see [gpu-training.md](gpu-training.md).

Per sample, in training. All twelve games ran the reduced batch (`envs_per_actor=2`,
`steps_per_update=512`) so that the slow GPU runs stay short; Connect Four also ran at full size.
GPU runs set `MODULAR_DEVICE_CONTEXT_MEMORY_MANAGER_SIZE=536870912` (see below).

| game | update s, CPU | update s, `actor_device=gpu` | update s, `device=gpu` | learner µs per sample, CPU | GPU | GPU slower by | actor inference µs per decision, CPU | `actor_device=gpu` |
|---|---|---|---|---|---|---|---|---|
| tic_tac_toe | 0.02 (0.02-0.02) | 0.02 (0.02-0.02) | 0.87 (0.85-0.88) | 11 | 833 | 78x | 6.6 | 9.4 |
| connect_four | 0.13 (0.12-0.13) | 0.14 (0.13-0.14) | 3.22 (3.14-3.22) | 69 | 2720 | 40x | 31.0 | 46.9 |
| kuhn_poker | 0.02 (0.02-0.02) | 0.02 (0.02-0.02) | 0.49 (0.49-0.51) | 3 | 453 | 133x | 3.0 | 3.1 |
| leduc_poker | 0.03 (0.03-0.03) | 0.03 (0.03-0.03) | 1.05 (1.03-1.06) | 7 | 976 | 135x | 6.1 | 7.6 |
| blackjack | 0.02 (0.02-0.02) | 0.02 (0.02-0.02) | 0.47 (0.46-0.47) | 3 | 439 | 157x | 3.2 | 3.1 |
| checkers | 0.24 (0.23-0.24) | 0.25 (0.25-0.26) | 6.01 (5.75-6.11) | 84 | 3642 | 43x | 40.8 | 56.9 |
| othello | 0.40 (0.38-0.40) | 0.42 (0.42-0.43) | 6.87 (6.74-7.06) | 180 | 4296 | 24x | 64.5 | 101.6 |
| chess | 0.58 (0.53-0.60) | 0.53 (0.53-0.54) | 15.94 (15.35-17.15) | 94 | 3667 | 39x | 31.5 | 44.0 |
| deckbuilder | 0.14 (0.13-0.14) | 0.13 (0.13-0.14) | 4.24 (4.18-4.25) | 63 | 3192 | 51x | 29.4 | 43.8 |
| solitaire | 1.48 (1.39-1.89) | 1.31 (1.29-1.32) | 17.97 (17.83-18.36) | 309 | 4621 | 15x | 117.4 | 127.3 |
| hextrade | 4.62 (4.57-4.75) | 5.15 (5.14-5.17) | 25.06 (24.09-25.23) | 1041 | 6969 | 7x | 265.2 | 313.6 |
| catanatron | 16.95 (16.94-18.00) | 18.10 (17.57-18.49) | 93.40 (93.11-103.51) | 836 | 6008 | 7x | 256.1 | 292.2 |

Connect Four at its full batch: 1.77 s per update on the CPU (collection 0.31 s, PPO 1.45 s),
2.02 s (2.01-2.05) with `actor_device=gpu` (collection 0.63 s), 55.6 s (53.3-57.4) with
`device=gpu` (PPO 55.3 s) and 52.9 s (50.9-53.1) with both.

- **`device=gpu`: the learner was 7x to 157x slower.** With a GPU the learner ran on one thread,
  and each sample made 14 projection calls forward and 14 backward. Every call copied and
  uploaded the weight matrix, ran one kernel and waited for the device. The batched engine runs
  a whole minibatch per call and keeps the weights on the device.
- **`actor_device=gpu` never ran inference on the GPU.** `Worker.infer` in
  `train/actor.mojo` always called `forward_cpu`, while `Worker.threads` returned 1 when the
  network had a GPU. The actors therefore ran the same CPU code on one thread instead of four,
  and inference per decision was up to 1.6x slower. The batched engine added
  `Worker.infer_device`, which runs a round of decisions on the GPU.
- **Each GPU process reserved about 14.6 GB of VRAM.** A d_model 64 Connect Four run took card
  memory from 1.3 GB to 16.1 GB in a quarter of a second, and four GPU actors plus a GPU learner
  asked for five such pools. `MODULAR_DEVICE_CONTEXT_MEMORY_MANAGER_SIZE=<bytes>` sets the pool
  size (2 GiB gave +2.05 GB of VRAM and identical results). The batched engine sets it for every
  process from `train.device_memory_mb` (default 2048) and `train.actor_device_memory_mb`
  (default 512), so no environment variable is needed now.

## Model-size crossover

### One frame at a time: CPU thread against the old GPU path

`model-speed` on 256 frames of each game, a 3-layer, 4-head network, one thread. Milliseconds per
frame, medians of three runs; the widest range was 4% of the median except where noted.

| frames from | tokens | d_model | parameters (M) | CPU forward | CPU forward+backward | GPU forward | GPU forward+backward | GPU slower by (forward / both) | budget per GPU call, µs |
|---|---|---|---|---|---|---|---|---|---|
| kuhn_poker | 3 | 64 | 0.15 | 0.016 | 0.046 | 0.75 | 1.32 | 48x / 29x | 1 |
| kuhn_poker | 3 | 128 | 0.57 | 0.047 | 0.130 | 0.93 | 2.41 | 20x / 19x | 3 |
| kuhn_poker | 3 | 256 | 2.26 | 0.155 | 0.435 | 1.52 | 6.22 | 9.8x / 14x | 11 |
| kuhn_poker | 3 | 512 | 8.97 | 0.667 | 3.20 | 3.32 | 16.4 | 5.0x / 5.1x | 48 |
| chess | 19 | 64 | 0.16 | 0.060 | 0.168 | 0.81 | 1.55 | 14x / 9.2x | 4 |
| chess | 19 | 128 | 0.61 | 0.165 | 0.459 | 1.03 | 2.91 | 6.2x / 6.3x | 12 |
| chess | 19 | 256 | 2.41 | 0.495 | 1.43 | 1.63 | 6.98 | 3.3x / 4.9x | 35 |
| chess | 19 | 512 | 9.53 | 2.03 | 8.57 | 4.03 | 19.0 | 2.0x / 2.2x | 145 |
| connect_four | 43 | 64 | 0.15 | 0.110 | 0.307 | 0.87 | 1.88 | 7.9x / 6.1x | 8 |
| connect_four | 43 | 128 | 0.58 | 0.266 | 0.772 | 1.12 | 3.56 | 4.2x / 4.6x | 19 |
| connect_four | 43 | 256 | 2.31 | 0.744 | 2.27 | 1.88 | 7.70 | 2.5x / 3.4x | 53 |
| connect_four | 43 | 512 | 9.21 | 2.79 | 12.0 | 4.80 | 21.4 | 1.7x / 1.8x | 199 |
| solitaire | 66 | 64 | 0.17 | 0.196 | 0.586 | 0.97 | 2.51 | 5.0x / 4.3x | 14 |
| solitaire | 66 | 128 | 0.65 | 0.487 | 1.49 | 1.54 | 4.48 | 3.2x / 3.0x | 35 |
| solitaire | 66 | 256 | 2.55 | 1.39 | 4.49 | 2.46 | 8.91 | 1.8x / 2.0x | 99 |
| solitaire | 66 | 512 | 10.09 | 5.29 | 21.0 | 9.46 | 30.1 | 1.8x / 1.4x | 378 |
| hextrade | 167 | 64 | 0.28 | 0.561 | 1.55 | 1.48 | 4.20 | 2.6x / 2.7x | 40 |
| hextrade | 167 | 128 | 1.06 | 1.28 | 3.83 | 2.40 | 6.98 | 1.9x / 1.8x | 91 |
| hextrade | 167 | 256 | 4.12 | 3.32 | 11.3 | 5.99 | 16.8 | 1.8x / 1.5x | 237 |
| hextrade | 167 | 512 | 16.23 | 12.9 | 46.5 | 29.5 | 66.5 | 2.3x / 1.4x | 919 |

The old path lost to a single CPU thread at every size, up to d_model 512 with 167 tokens.

"Budget per GPU call" is the CPU's whole forward time divided by the 14 projection calls a frame
makes. A per-frame offload has to spend less than this per call, transfers and waiting included,
even if the GPU did the arithmetic in no time, just to match one CPU thread. One trivial kernel
plus a wait for the device costs 18–25 µs on this card (below), which is more than the budget at
d_model 64 up to 66 tokens and at d_model 128 up to 43 tokens. Against all eight cores the budget
is about seven times smaller, and then it is under 25 µs for everything except d_model 256 at 167
tokens and d_model 512 at 43 tokens or more. Only batching across frames can work.

### A whole minibatch at a time: what the card can do

`gpu-ceiling` runs a dense layer and a transformer layer's forward pass (the qkv projection,
attention scores, softmax, context, output projection and feed-forward with GELU) over frames x
tokens x d_model in one go: weights already on the device, one upload, one download, one wait.
Medians of three runs of nine timings each; times in milliseconds.

| d_model | tokens | frames | dense, with transfers / on device / tiled | dense GFLOP/s, plain / tiled | layer, plain / tiled | tiled layer µs per frame |
|---|---|---|---|---|---|---|
| 64 | 16 | 64 | 0.060 / 0.034 / 0.030 | 246 / 279 | 0.23 / 0.16 | 2 |
| 64 | 16 | 1024 | 0.403 / 0.199 / 0.052 | 674 / 2582 | 2.07 / 0.91 | 1 |
| 64 | 64 | 64 | 0.123 / 0.064 / 0.029 | 525 / 1154 | 0.71 / 0.39 | 6 |
| 64 | 64 | 1024 | 1.452 / 0.731 / 0.153 | 734 / 3507 | 17.09 / 12.73 | 12 |
| 64 | 160 | 64 | 0.262 / 0.126 / 0.061 | 666 / 1380 | 4.80 / 4.20 | 66 |
| 64 | 160 | 1024 | 3.656 / 1.994 / 0.329 | 673 / 4079 | 80.63 / 69.84 | 68 |
| 128 | 16 | 64 | 0.098 / 0.065 / 0.035 | 517 / 957 | 0.67 / 0.29 | 5 |
| 128 | 16 | 1024 | 1.167 / 0.758 / 0.493 | 708 / 1089 | 10.69 / 7.50 | 7 |
| 128 | 64 | 64 | 0.316 / 0.208 / 0.095 | 646 / 1411 | 2.89 / 1.63 | 25 |
| 128 | 64 | 1024 | 4.352 / 3.229 / 2.677 | 665 / 802 | 53.43 / 42.59 | 42 |
| 128 | 160 | 64 | 0.739 / 0.476 / 0.262 | 705 / 1281 | 10.48 / 7.78 | 122 |
| 128 | 160 | 1024 | 10.536 / 7.608 / 6.579 | 706 / 816 | 173.32 / 142.32 | 139 |
| 256 | 16 | 64 | 0.504 / 0.444 / 0.155 | 302 / 866 | 4.06 / 2.21 | 35 |
| 256 | 16 | 1024 | 6.345 / 5.826 / 5.337 | 369 / 402 | 45.49 / 44.12 | 43 |
| 256 | 64 | 64 | 1.803 / 1.859 / 1.415 | 289 / 379 | 13.74 / 12.30 | 192 |
| 256 | 64 | 1024 | 23.888 / 22.033 / 20.422 | 390 / 421 | 185.56 / 180.15 | 176 |
| 256 | 160 | 64 | 4.179 / 3.908 / 2.989 | 343 / 449 | 34.00 / 31.09 | 486 |
| 256 | 160 | 1024 | 60.849 / 54.988 / 42.892 | 391 / 501 | 489.66 / 453.58 | 443 |
| 512 | 16 | 64 | 2.103 / 2.225 / 0.889 | 241 / 604 | 15.32 / 10.48 | 164 |
| 512 | 16 | 1024 | 22.336 / 21.710 / 18.325 | 396 / 469 | 171.34 / 155.09 | 151 |
| 512 | 64 | 64 | 6.610 / 6.329 / 5.187 | 339 / 414 | 50.96 / 42.42 | 663 |
| 512 | 64 | 1024 | 86.222 / 82.306 / 69.461 | 417 / 495 | 674.31 / 602.39 | 588 |
| 512 | 160 | 64 | 15.118 / 14.263 / 11.768 | 376 / 456 | 120.40 / 103.19 | 1612 |

- **Fixed costs are small once batched.** One trivial kernel and a wait is 18–25 µs. Waiting
  after each of a layer's seven kernels instead of once adds 0.1 ms to the smallest 64-frame
  layers and 2.6 ms to the largest (2–14% of the layer).
  Uploading and downloading 1024 x 64 x 128 floats adds about 1.1 ms to a 3.2 ms dense layer.
- **The plain kernel (one output element per thread) reaches 240–730 GFLOP/s.** The tiled kernel
  (each thread computes a 4 x 4 block of outputs) reaches 2,600–4,100 GFLOP/s at d_model 64 and
  1024 frames but only 400–500 at d_model 256 and 512. Throughput falls as the weight matrix grows from 16 KB to
  1 MB, so the remaining gain is in blocking over the weights, which these kernels do not do.
- **Attention is the slow part at many tokens.** At d_model 64 and 160 tokens the projections
  take about 3 of the layer's 70 ms. The scores, softmax and context kernels are unoptimized.
- **Per frame, 16 to 256 frames a call is the best range** for the layer at 64 or more tokens;
  1024-frame calls are up to twice as slow per frame.
- Waiting for the device spins: a GPU process keeps one CPU core at 100%.

Three layers forward on the GPU against the CPU, per frame, at the best measured batch:

| d_model | tokens | CPU forward µs, 1 thread | CPU forward+backward µs, 1 thread | GPU 3 layers forward µs | GPU against 1 CPU thread | GPU against 7 threads' worth |
|---|---|---|---|---|---|---|
| 64 | 16 | 60 | 168 | 3 | 20x | 2.9x |
| 64 | 64 | 196 | 586 | 18 | 11x | 1.6x |
| 64 | 160 | 561 | 1549 | 75 | 7.5x | 1.1x |
| 128 | 16 | 165 | 459 | 14 | 12x | 1.7x |
| 128 | 64 | 487 | 1490 | 72 | 6.8x | 1.0x |
| 128 | 160 | 1275 | 3826 | 189 | 6.7x | 1.0x |
| 256 | 16 | 495 | 1427 | 104 | 4.8x | 0.7x |
| 256 | 64 | 1390 | 4491 | 433 | 3.2x | 0.5x |
| 256 | 160 | 3322 | 11253 | 1329 | 2.5x | 0.4x |
| 512 | 16 | 2025 | 8573 | 432 | 4.7x | 0.7x |
| 512 | 64 | 5291 | 20993 | 1765 | 3.0x | 0.4x |
| 512 | 160 | 12867 | 46548 | 4617 | 2.8x | 0.4x |

The CPU columns come from the nearest game's frames (chess 19 tokens, Solitaire 66, Hextrade 167)
and include the embedding and the heads, which the GPU number leaves out, so the comparison
favours the GPU. "7 threads' worth" is the best CPU scaling measured above.

With these kernels a batched GPU forward pass is 2.5–20 times one CPU thread, which is about
level with the whole CPU at d_model 128 and behind it at d_model 256 and 512, where the plain
kernels are slowest. The crossover therefore depends on kernel quality more than on model size.
The dense layer shows the card can do about five times better than the plain kernel when the
weights are handled well. A learner also needs every backward kernel, which this benchmark does
not cover.

## What a GPU could buy per game

The bounds assume the offloaded part costs nothing (Amdahl). The estimates assume a batched GPU
path whose forward+backward per sample costs 2.8 times the GPU forward time measured above for the
game's width, layers and tokens. "4x kernels" assumes kernels four times faster than the plain
ones, which the tiled dense layer reached only at d_model 64. The estimates leave out the
embedding, the heads, the optimizer and transfers.

| game | CPU learner µs per sample | GPU estimate µs per sample | bound: learner / actors / both | plain kernels: learner / both | 4x kernels: learner / both | 4x kernels, both, `epochs=4` |
|---|---|---|---|---|---|---|
| tic_tac_toe | 9 | – | 2.3x / 1.21x / 3.8x | – | – | – |
| connect_four | 69 | 73 | 4.8x / 1.17x / 16x | 1.0x / 1.0x | 2.4x / 3.2x | 3.4x |
| kuhn_poker | 3 | – | 1.2x / 1.05x / 1.3x | – | – | – |
| leduc_poker | 8 | – | 1.5x / 1.08x / 1.7x | – | – | – |
| blackjack | 3 | – | 1.2x / 1.05x / 1.3x | – | – | – |
| checkers | 93 | 97 | 3.9x / 1.13x / 7.1x | 1.0x / 1.0x | 2.2x / 2.7x | 3.1x |
| othello | 193 | 205 | 5.0x / 1.13x / 12x | 1.0x / 1.0x | 2.4x / 3.0x | 3.3x |
| chess | 87 | 66 | 4.2x / 1.12x / 7.6x | 1.2x / 1.3x | 2.6x / 3.4x | 4.0x |
| deckbuilder | 52 | 39 | 5.0x / 1.14x / 13x | 1.2x / 1.3x | 2.8x / 4.0x | 4.4x |
| solitaire | 243 | 208 | 7.6x / 1.12x / 37x | 1.1x / 1.2x | 3.1x / 4.2x | 4.4x |
| hextrade | 995 | 529 | 6.8x / 1.15x / 69x | 1.7x / 1.9x | 3.8x / 6.9x | 7.2x |
| catanatron | 846 | 529 | 5.9x / 1.11x / 15x | 1.5x / 1.5x | 3.3x / 4.7x | 5.3x |

The four smallest games have no estimate: their updates take 0.07–0.21 s, the engine or fixed
costs dominate, and a few device round trips per minibatch would already cost a visible share.

- **GPU actors alone are never worth it**: at most 1.21x even if inference were free.
- **A GPU learner is where the gain is**, and it needs good kernels: with plain ones it ties the
  CPU on Connect Four, checkers and Othello.
- **Hextrade and Catanatron gain most**, because they have the most tokens and the CPU scales
  worst on them (4.0x from 16 threads on Hextrade).
- **Once the learner is fast, the actors matter.** With 4x kernels, moving inference too takes
  Hextrade from 3.8x to 6.9x. After that the Python engine caps Catanatron (15x bound) and
  checkers (7.1x).

### Estimates against the batched engine

Speedups in environment steps per second at `epochs=2`, from
[gpu-training.md](gpu-training.md), next to the estimates above for the same setup (learner only
where the engine's best setup keeps the actors on the CPU).

| game | engine's best setup | estimate, plain kernels | estimate, 4x kernels | measured |
|---|---|---|---|---|
| connect_four | GPU learner | 1.0x | 2.4x | 1.20x |
| checkers | GPU learner | 1.0x | 2.2x | 1.42x |
| chess | GPU learner | 1.2x | 2.6x | 1.42x |
| othello | GPU learner and actors | 1.0x | 3.0x | 1.70x |
| deckbuilder | GPU learner and actors | 1.3x | 4.0x | 0.95x |
| solitaire | GPU learner and actors | 1.2x | 4.2x | 1.28x |
| hextrade | GPU learner and actors | 1.9x | 6.9x | 2.98x |
| catanatron | GPU learner and actors | 1.5x | 4.7x | 2.54x |

- **The engine landed between the two estimates** on seven of eight games. Its kernels are
  blocked and vectorized, so they beat the plain ones: the learner takes 47 µs per sample on
  Connect Four against an estimate of 73, and 308 on Hextrade against 529.
- **The 4x column was too optimistic about everything except the kernels.** It left out the
  embedding, the value head, the optimizer and transfers, which stay on the CPU. They are now
  about half of the learner's time on Hextrade (140 of 308 µs).
- **Deckbuilder was estimated wrong**: a gain of 1.2–1.3x against a measured tie. At 15 tokens
  per frame the parts the estimate left out are most of the cost.
- **The four small games lose 10–35%**, as the fixed costs suggested.
- **GPU actors add 1.19x on Hextrade** on top of a GPU learner (1,544 to 1,839 steps per
  second), and cost time below about 60 tokens per frame.

## Recommendations

Use the devices in [gpu-training.md](gpu-training.md#recommended-settings):

| games | `train.device` | `train.actor_device` |
|---|---|---|
| hextrade, catanatron, othello, solitaire | `gpu` | `gpu` |
| checkers, chess, connect_four | `gpu` | `cpu` |
| deckbuilder, leduc_poker, tic_tac_toe, kuhn_poker, blackjack | `cpu` | `cpu` |

This replaces this note's earlier advice to train every game on the CPU, which held only for the
old path. `device = "auto"` still means CPU.

1. **Next, move what the learner still does on the CPU.** The split above put 74–87% of an
   update in the learner's passes; with those about three times faster on Hextrade, the
   embedding and value head, the actors' inference and the engines are what remains.
2. **Collection is the next bound for the Python games.** With a free learner and free
   inference, the engine caps Catanatron at 15x and checkers at 7.1x.
3. **Leave the memory caps on.** Without them five processes each reserve 85% of the card.
4. **Consider `train.learner_threads=8` for games trained on the CPU on this machine** (below).

On `train.learner_threads=8`: with a CPU learner it made updates 9–14% faster on chess, Othello,
Solitaire and Hextrade and 11% slower on Connect Four, so it is a per-game setting, not a new
default. Catanatron was not measured but has Hextrade's cost per sample. It was not measured with
a GPU learner.

## Not measured

- The batched engine. Its numbers come from [gpu-training.md](gpu-training.md), measured by
  `benchmarks/speed/devices.py`; this note's harnesses were not run against it.
- The time split with a GPU learner or GPU actors. The timers work there (checked on Connect
  Four), but no table here uses them.
- d_model above 128 in training. The model sweep covers it per frame only.
- The integrated GPU, and any machine other than this one.
