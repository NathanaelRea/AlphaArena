# Training on the GPU: which games gain, 21 December 2026

The learner can now run the transformer and the policy head for a whole minibatch on the GPU, and
actors can do the same for a round of decisions. This note records how much faster training gets
per game on one machine, which device setup to use, what the change cost in memory, and what did
not work.

- Games with many tokens per frame gain a lot: hextrade and Catanatron train about 3 times as
  many environment steps per second with the learner and the actors on the GPU.
- Mid-sized board games gain 1.2 to 1.7 times: Othello and solitaire with everything on the GPU;
  checkers, chess and Connect Four with only the learner on it.
- Small games lose: deckbuilder is a tie, and tic-tac-toe, Kuhn poker, Leduc poker and blackjack
  are 10 to 35 percent slower on the GPU. Keep them on the CPU.
- `auto` still means CPU. A rule that would pick the GPU is proposed [below](#recommended-settings)
  but not implemented, because it would change the default results of existing configs.
- CPU training is unchanged bit for bit. GPU training matches it to float32 rounding and gives the
  same bits on every run.

## Results

Environment steps per second over a whole update (collection plus the PPO update) and seconds of
PPO per update, with each game's default config. Medians of three runs. "Tokens per frame" is the
mean number of transformer tokens in a frame. The speedup compares steps per second with the
CPU-only run.

| Game | Tokens per frame | Epochs | CPU steps/s | CPU PPO s | Best GPU setup | Its steps/s | Its PPO s | Speedup |
|---|---|---|---|---|---|---|---|---|
| hextrade | 167 | 2 | 617 | 120.45 | GPU learner and actors | 1,839 | 35.83 | 2.98x |
| hextrade | 167 | 4 | 335 | 234.37 | GPU learner and actors | 1,064 | 70.20 | 3.17x |
| catanatron | 160 | 2 | 683 | 218.25 | GPU learner and actors | 1,733 | 71.63 | 2.54x |
| catanatron | 160 | 4 | 353 | 459.03 | GPU learner and actors | 1,042 | 143.78 | 2.95x |
| othello | 65 | 2 | 3,119 | 4.02 | GPU learner and actors | 5,298 | 2.17 | 1.70x |
| othello | 65 | 4 | 1,733 | 8.00 | GPU learner and actors | 3,006 | 4.40 | 1.73x |
| solitaire | 66 | 2 | 1,733 | 31.38 | GPU learner and actors | 2,222 | 24.84 | 1.28x |
| solitaire | 66 | 4 | 806 | 68.17 | GPU learner and actors | 1,176 | 48.68 | 1.46x |
| checkers | 33 | 2 | 5,775 | 3.37 | GPU learner, CPU actors | 8,177 | 2.10 | 1.42x |
| checkers | 33 | 4 | 3,309 | 6.73 | GPU learner, CPU actors | 4,947 | 4.20 | 1.50x |
| chess | 19 | 2 | 5,588 | 4.96 | GPU learner, CPU actors | 7,941 | 3.16 | 1.42x |
| chess | 19 | 4 | 3,137 | 9.64 | GPU learner, CPU actors | 4,627 | 6.16 | 1.47x |
| connect_four | 43 | 2 | 7,325 | 1.40 | GPU learner, CPU actors | 8,799 | 1.12 | 1.20x |
| connect_four | 43 | 4 | 3,973 | 2.84 | GPU learner, CPU actors | 4,872 | 2.27 | 1.23x |
| deckbuilder | 15 | 2 | 8,404 | 3.50 | GPU learner and actors | 7,979 | 3.84 | 0.95x |
| deckbuilder | 15 | 4 | 4,257 | 7.62 | GPU learner and actors | 4,274 | 7.72 | 1.00x |
| leduc_poker | 4 | 2 | 25,345 | 0.09 | GPU learner, CPU actors | 23,142 | 0.13 | 0.91x |
| leduc_poker | 4 | 4 | 19,675 | 0.17 | GPU learner, CPU actors | 16,536 | 0.23 | 0.84x |
| tic_tac_toe | 10 | 2 | 42,900 | 0.04 | GPU learner, CPU actors | 33,521 | 0.06 | 0.78x |
| tic_tac_toe | 10 | 4 | 28,126 | 0.08 | GPU learner, CPU actors | 19,662 | 0.12 | 0.70x |
| kuhn_poker | 3 | 2 | 40,370 | 0.01 | GPU learner, CPU actors | 29,596 | 0.04 | 0.73x |
| kuhn_poker | 3 | 4 | 32,155 | 0.03 | GPU learner, CPU actors | 20,980 | 0.08 | 0.65x |
| blackjack | 3 | 2 | 32,662 | 0.03 | GPU learner, CPU actors | 24,951 | 0.07 | 0.76x |
| blackjack | 3 | 4 | 26,217 | 0.05 | GPU learner, CPU actors | 17,789 | 0.14 | 0.68x |

Every game's default config uses two epochs. `train.epochs=4` doubles the PPO work, so the
learner's share of an update grows and so does the GPU's gain. [All three setups](#all-setups) are
listed at the end.

## Recommended settings

| Games | `train.device` | `train.actor_device` |
|---|---|---|
| hextrade, catanatron, othello, solitaire | `gpu` | `gpu` |
| checkers, chess, connect_four | `gpu` | `cpu` |
| deckbuilder, leduc_poker, tic_tac_toe, kuhn_poker, blackjack | `cpu` | `cpu` |

For example:

```sh
./alphaarena train configs/hextrade.toml --set train.device=gpu --set train.actor_device=gpu
```

The pattern behind the table, for this machine (8 cores against one RX 9070 XT):

- Put the learner on the GPU when frames have about 20 tokens or more at `d_model` 96 or more.
  Deckbuilder (15 tokens) is the break-even point. Chess has only 19 tokens but about 28 actions
  per frame and four layers, which is enough.
- Put the actors on the GPU as well when frames have about 60 tokens or more. Below that, CPU
  actors are faster: at 43 tokens (Connect Four) collection takes about 40 percent longer with GPU actors.

This would be the rule for `auto`. It is not implemented, and the configs still say `auto`, for
two reasons that need a decision from the project's owner:

- GPU results differ from CPU results in float32 rounding. If `auto` chose the GPU, the same
  config and seed would give different checkpoints on machines with and without a GPU, and
  different results from earlier runs of the same config.
- The thresholds come from one machine. A slower GPU or a CPU with more cores moves them.

## What runs where

With `train.device=gpu` the learner packs the tokens of every frame of a minibatch into one
matrix and runs the transformer layers, the policy head and the reference-field projections on
the device. The CPU still builds each frame's input embeddings, runs the value head, and does the
optimizer step. Weights stay on the device between minibatches and are re-sent after each
optimizer step. Gradients are summed on the device and read back once per minibatch.

With `train.actor_device=gpu` each actor process does the same for one round of decisions.
`eval`, planners, teachers and cloning predict one frame at a time and always use the CPU; asking
them for a GPU prints a note.

Sums on the device run in a fixed order with no atomic adds, so a GPU run repeats exactly.
`./alphaarena check-gpu` and `target/tests/model --gpu` (both run by `uv run aa test-gpu`) compare
the device with the CPU: the
largest output difference is 7e-8, the largest gradient difference is 9e-6 of the parameter's
largest gradient, and two device runs agree bit for bit.

## Memory

Each GPU process reserves a fixed amount of device memory when it starts:
`train.device_memory_mb` (default 2048) for the learner and `train.actor_device_memory_mb`
(default 512) for each actor, plus about 200 MiB the runtime takes per process. Hextrade with
the learner and four actors on the GPU uses 5.2 GiB. A minibatch that does not fit is run as
several device batches, so a smaller cap costs speed, not correctness: hextrade fits about 200
frames per device batch at the default.

These caps exist because of a failure during this work. The Mojo runtime's memory manager
reserves almost all of the card's memory, plus 1.4 GiB of pinned host memory, for every process
that opens the GPU, whatever the process asks for. A timing run with a learner and four actors on
the GPU therefore tried to reserve five times the card's 16 GiB. The driver moved about 14.7 GiB
of it into system RAM, and the kernel's out-of-memory killer stopped the desktop session. The fix
has three parts:

- Every process sets the runtime's cap before it opens the device
  (`MODULAR_DEVICE_CONTEXT_MEMORY_MANAGER_SIZE` and its host counterpart).
- The engine allocates its buffers once and carves every batch out of them.
- A batch is sized from its shapes before anything runs, and split if it does not fit.

After the fix the same setup grows device memory by the configured amount and does not spill
into system RAM.

## What made it fast

The first batched version was correct and slower than the CPU. Three findings changed that, all
specific to how this GPU runs Mojo kernels:

- A kernel's time follows the longest loop a thread runs, not the total work. Kernels now keep
  loops short: matrix products hold a block of outputs in registers, sums use eight independent
  accumulators, and long sums are cut into segments that a second kernel adds in a fixed order.
- Narrow loads are expensive. Reading eight neighbouring values with one load instead of eight
  made the attention product 9 times faster and the dense layers 1.4 times faster.
- Attention is limited by how often it sweeps the tokens-by-tokens score matrices. Keeping raw
  scores and computing probabilities while reading them, and folding the softmax backward pass
  into the kernel that computes the score gradients, cut 16 sweeps per layer to about 7.

Per sample, forward and backward, the learner went from 106 to 47 microseconds on Connect Four
(the CPU takes 69 with 16 threads) and from 1,359 to 308 on hextrade (CPU: 1,010).

## What did not work

- The earlier GPU path sent each frame's dense layers to the device one at a time. It was 37 to
  90 times slower than the CPU (tic-tac-toe PPO 3.98 s against 0.044 s, Connect Four 16.9 s
  against 0.46 s at 2,048 steps), because launch and transfer latency swamps the work. It was
  replaced, not tuned.
- Reference fields on the CPU. Hextrade's 22 reference projections took a third of the batched
  learner's time on the CPU and did not speed up beyond four threads, so they moved to the
  device.
- More CPU threads for the part that stays on the CPU. Embedding and the value head stop
  scaling at about four threads. They are limited by memory traffic from the per-frame tapes,
  not by arithmetic.
- More device memory than the default. Halving the learner's cap to 1 GiB cost hextrade 3 percent
  per sample (measured before the attention work), so doubling it would gain less.
- GPU actors for small frames. A round of decisions is a small batch, and below about 60 tokens
  per frame the CPU's 16 threads finish it sooner.

## Remaining opportunities

- The CPU part is now about half of the learner's time on hextrade (140 of 308 microseconds per
  sample). Moving the input embeddings and the value head to the device, or building them
  without a tape per frame, is the largest remaining gain.
- Laying out a batch's index arrays is single-threaded (15 microseconds per hextrade frame).
- The learner and the actors take turns, so the GPU is idle during collection when actors are on
  the CPU, and the CPU is mostly idle during the update. Collecting the next batch while the
  learner updates would use both.
- Each reference field and each action slot launches its own small kernels. One launch for all
  of them would help games with many reference fields.
- The `auto` rule above, once the reproducibility question is settled.

## How this was measured

- Machine: Ryzen 7 9800X3D (8 cores, 16 threads), 31 GB RAM, Radeon RX 9070 XT (16 GB), which
  also drives the desktop.
- `benchmarks/speed/devices.py` with `--out` writes the runs and with `--table` prints the
  medians. Each run trains two updates of the game's default config with background evaluation
  off and records the second update. Three runs per game, setup and epoch count: 216 runs, one
  at a time. The raw rows are in `benchmarks/speed/results/devices-2026-12-21.json`.
- `target/release/model-speed` (built by `uv run aa model-speed`) with `--gpu` gives the per-sample times, and with `--gpu-trace`
  the time of each group of device kernels.
- CPU bit-identity: two updates of Connect Four and tic-tac-toe with 16 learner threads give the
  same metrics (timing fields aside) and the same checkpoint weights and optimizer state as the
  commit this work started from.

## All setups

| Game | Epochs | Setup | Collect s | PPO s | Env steps/s |
|---|---|---|---|---|---|
| hextrade | 2 | CPU | 20.55 | 120.45 | 617 |
| hextrade | 2 | GPU learner, CPU actors | 20.42 | 36.21 | 1,544 |
| hextrade | 2 | GPU learner and actors | 11.45 | 35.83 | 1,839 |
| hextrade | 4 | CPU | 20.00 | 234.37 | 335 |
| hextrade | 4 | GPU learner, CPU actors | 20.35 | 70.69 | 938 |
| hextrade | 4 | GPU learner and actors | 9.97 | 70.20 | 1,064 |
| catanatron | 2 | CPU | 43.11 | 218.25 | 683 |
| catanatron | 2 | GPU learner, CPU actors | 42.40 | 70.54 | 1,582 |
| catanatron | 2 | GPU learner and actors | 31.31 | 71.63 | 1,733 |
| catanatron | 4 | CPU | 48.69 | 459.03 | 353 |
| catanatron | 4 | GPU learner, CPU actors | 44.64 | 159.20 | 883 |
| catanatron | 4 | GPU learner and actors | 28.85 | 143.78 | 1,042 |
| othello | 2 | CPU | 0.97 | 4.02 | 3,119 |
| othello | 2 | GPU learner, CPU actors | 0.96 | 2.17 | 4,980 |
| othello | 2 | GPU learner and actors | 0.76 | 2.17 | 5,298 |
| othello | 4 | CPU | 0.96 | 8.00 | 1,733 |
| othello | 4 | GPU learner, CPU actors | 0.96 | 4.32 | 2,939 |
| othello | 4 | GPU learner and actors | 0.77 | 4.40 | 3,006 |
| solitaire | 2 | CPU | 4.26 | 31.38 | 1,733 |
| solitaire | 2 | GPU learner, CPU actors | 4.53 | 26.66 | 1,983 |
| solitaire | 2 | GPU learner and actors | 2.98 | 24.84 | 2,222 |
| solitaire | 4 | CPU | 5.43 | 68.17 | 806 |
| solitaire | 4 | GPU learner, CPU actors | 4.08 | 48.41 | 1,156 |
| solitaire | 4 | GPU learner and actors | 2.88 | 48.68 | 1,176 |
| checkers | 2 | CPU | 1.08 | 3.37 | 5,775 |
| checkers | 2 | GPU learner, CPU actors | 1.04 | 2.10 | 8,177 |
| checkers | 2 | GPU learner and actors | 1.33 | 2.09 | 7,504 |
| checkers | 4 | CPU | 1.11 | 6.73 | 3,309 |
| checkers | 4 | GPU learner, CPU actors | 1.05 | 4.20 | 4,947 |
| checkers | 4 | GPU learner and actors | 1.31 | 4.19 | 4,719 |
| chess | 2 | CPU | 1.26 | 4.96 | 5,588 |
| chess | 2 | GPU learner, CPU actors | 1.23 | 3.16 | 7,941 |
| chess | 2 | GPU learner and actors | 1.82 | 3.18 | 6,962 |
| chess | 4 | CPU | 1.30 | 9.64 | 3,137 |
| chess | 4 | GPU learner, CPU actors | 1.26 | 6.16 | 4,627 |
| chess | 4 | GPU learner and actors | 1.82 | 6.17 | 4,290 |
| connect_four | 2 | CPU | 0.30 | 1.40 | 7,325 |
| connect_four | 2 | GPU learner, CPU actors | 0.29 | 1.12 | 8,799 |
| connect_four | 2 | GPU learner and actors | 0.41 | 1.13 | 8,076 |
| connect_four | 4 | CPU | 0.30 | 2.84 | 3,973 |
| connect_four | 4 | GPU learner, CPU actors | 0.30 | 2.27 | 4,872 |
| connect_four | 4 | GPU learner and actors | 0.45 | 2.32 | 4,506 |
| deckbuilder | 2 | CPU | 0.72 | 3.50 | 8,404 |
| deckbuilder | 2 | GPU learner, CPU actors | 0.69 | 3.85 | 7,787 |
| deckbuilder | 2 | GPU learner and actors | 0.59 | 3.84 | 7,979 |
| deckbuilder | 4 | CPU | 0.72 | 7.62 | 4,257 |
| deckbuilder | 4 | GPU learner, CPU actors | 0.69 | 7.73 | 4,217 |
| deckbuilder | 4 | GPU learner and actors | 0.59 | 7.72 | 4,274 |
| leduc_poker | 2 | CPU | 0.13 | 0.09 | 25,345 |
| leduc_poker | 2 | GPU learner, CPU actors | 0.11 | 0.13 | 23,142 |
| leduc_poker | 2 | GPU learner and actors | 0.17 | 0.12 | 19,428 |
| leduc_poker | 4 | CPU | 0.12 | 0.17 | 19,675 |
| leduc_poker | 4 | GPU learner, CPU actors | 0.11 | 0.23 | 16,536 |
| leduc_poker | 4 | GPU learner and actors | 0.18 | 0.23 | 13,636 |
| tic_tac_toe | 2 | CPU | 0.02 | 0.04 | 42,900 |
| tic_tac_toe | 2 | GPU learner, CPU actors | 0.02 | 0.06 | 33,521 |
| tic_tac_toe | 2 | GPU learner and actors | 0.07 | 0.05 | 23,262 |
| tic_tac_toe | 4 | CPU | 0.02 | 0.08 | 28,126 |
| tic_tac_toe | 4 | GPU learner, CPU actors | 0.02 | 0.12 | 19,662 |
| tic_tac_toe | 4 | GPU learner and actors | 0.07 | 0.10 | 16,833 |
| kuhn_poker | 2 | CPU | 0.05 | 0.01 | 40,370 |
| kuhn_poker | 2 | GPU learner, CPU actors | 0.05 | 0.04 | 29,596 |
| kuhn_poker | 2 | GPU learner and actors | 0.07 | 0.03 | 25,044 |
| kuhn_poker | 4 | CPU | 0.05 | 0.03 | 32,155 |
| kuhn_poker | 4 | GPU learner, CPU actors | 0.05 | 0.08 | 20,980 |
| kuhn_poker | 4 | GPU learner and actors | 0.07 | 0.07 | 19,088 |
| blackjack | 2 | CPU | 0.10 | 0.03 | 32,662 |
| blackjack | 2 | GPU learner, CPU actors | 0.09 | 0.07 | 24,951 |
| blackjack | 2 | GPU learner and actors | 0.13 | 0.06 | 21,658 |
| blackjack | 4 | CPU | 0.10 | 0.05 | 26,217 |
| blackjack | 4 | GPU learner, CPU actors | 0.10 | 0.14 | 17,789 |
| blackjack | 4 | GPU learner and actors | 0.13 | 0.12 | 16,331 |
