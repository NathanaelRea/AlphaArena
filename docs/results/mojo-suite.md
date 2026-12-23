# Mojo training and evaluation across the game suite

Since `067a075`, two optimization passes have cut the time for four large checkpoint
evaluations by more than 90%. Across 30 training configs, the median speedup was
**1.23× on CPU** and **1.05× on GPU**. Picking the faster learner device for each
game and comparing with the original CPU run yielded a median training speedup
of 1.25× and a maximum of 2.16× on Hextrade.

These are ratios of **median CLI wall times over three runs**, including process startup,
device initialization, checkpoint I/O and output. Higher is faster. A ratio below 1 means
a slowdown. The machine had a Ryzen 7 9800X3D and a Radeon RX 9070 XT. Other processes
could use the host, and many small games finish in tens of milliseconds. Treat small
differences as noise until repeated on the target workload.

## Where 10× showed up

The GPU helps most when enough simultaneous decisions fill a batch. The original
evaluator ran on CPU even when asked for GPU. The results below therefore combine a
device change with the Mojo improvements. All runs used float32.

| Evaluation | Games | Max envs | GPU embeddings | Original CPU (s) | Batched GPU (s) | Speedup |
|---|---:|---:|---|---:|---:|---:|
| Deckbuilder | 500 | 500 | on | 5.333 | 0.483 | 11.05× |
| Hextrade | 512 | 512 | on | 24.481 | 1.891 | 12.95× |
| Solitaire draw 1 | 128 | 128 | off | 7.205 | 0.604 | 11.92× |
| Solitaire draw 3 | 128 | 128 | off | 6.406 | 0.558 | 11.49× |

Deckbuilder and Hextrade use larger batches here than in the standard sweep below.
For Hextrade, the original ran with 128 environments and the GPU with 512. Both made the
same 18,267 checkpoint decisions. The three GPU runs in the table took 1.89–1.91 s.
Two more checks took 1.88 s and 2.86 s as host load varied. The GPU now reuses
one layer’s buffers across the transformer when evaluating just the policy. With the
same 1 GiB memory limit, this raised the largest batch from 58 decisions to 178. In a
separate GPU-to-GPU comparison with identical settings that reduced the median wall
time from 2.264 s to 1.891 s. The runtime still reserves its configured memory limit.

Leduc Poker has a different one-time cost. Two fresh CPU evaluator processes played
the same 256 games in 1.793 s with an empty [reference policy cache](../openspiel.md)
and 0.058 s after the first process populated it. This one cold/warm pair measures
reuse of the reference bot's CFR+ solve. Both binaries had a warm cache in the sweep.

## All shipped configurations

Training compares each learner with the original **on the same device**, with CPU actors.
Both evaluation columns compare against the original CPU evaluator, always using the
original CPU checkpoint. Training on the Solitaire config samples both draw modes.
The two separate evaluations use that same mixed checkpoint.

| Config or draw mode | Train CPU | Train GPU | Eval games | Eval CPU | Eval GPU |
|---|---:|---:|---:|---:|---:|
| `arena` | 1.34× | 1.05× | 256 | 2.41× | 0.19× |
| `auction` | 1.14× | 1.13× | 256 | 2.50× | 0.31× |
| `blackjack` | 1.19× | 1.02× | 400 | 1.22× | 0.33× |
| `catanatron` | 1.46× | 1.08× | 16 | 1.51× | 1.41× |
| `checkers` | 1.39× | 1.24× | 64 | 1.96× | 0.74× |
| `chess` | 1.22× | 1.16× | 64 | 1.70× | 0.92× |
| `commitment` | 1.22× | 1.03× | 256 | 1.14× | 0.06× |
| `connect_four` | 1.31× | 1.07× | 256 | 3.83× | 0.88× |
| `council` | 1.38× | 1.01× | 256 | 2.24× | 0.15× |
| `deckbuilder` | 1.32× | 1.16× | 500 | 7.45× | 5.64× |
| `diagnostic_chain` | 1.15× | 1.03× | 256 | 1.64× | 0.09× |
| `diagnostic_delay` | 1.21× | 0.97× | 256 | 1.64× | 0.09× |
| `diagnostic_recall` | 1.31× | 0.99× | 256 | 1.83× | 0.12× |
| `dice` | 1.76× | 1.05× | 256 | 1.73× | 0.19× |
| `draft` | 1.46× | 0.99× | 256 | 2.70× | 0.27× |
| `dungeon` | 1.31× | 1.00× | 256 | 1.95× | 0.41× |
| `expedition` | 0.87× | 1.11× | 256 | 2.34× | 0.24× |
| `hextrade` | 1.24× | 1.26× | 128 | 5.41× | 7.52× |
| `kuhn_poker` | 1.35× | 1.06× | 400 | 1.22× | 0.38× |
| `leduc_poker` | 1.22× | 0.88× | 256 | 1.46× | 0.40× |
| `othello` | 1.06× | 1.03× | 96 | 2.87× | 2.82× |
| `pushbox` | 1.21× | 0.95× | 256 | 1.41× | 1.31× |
| `skirmish` | 1.17× | 1.05× | 256 | 2.19× | 1.36× |
| `solitaire` | 1.19× | 1.17× | — | — | — |
| `solitaire_draw1` | — | — | 128 | 7.41× | 11.92× |
| `solitaire_draw3` | — | — | 128 | 8.09× | 11.49× |
| `supply` | 1.25× | 1.21× | 256 | 1.36× | 0.40× |
| `territory` | 1.14× | 1.45× | 256 | 0.96× | 0.48× |
| `tic_tac_toe` | 0.97× | 1.19× | 300 | 1.08× | 0.26× |
| `toy` | 1.15× | 1.02× | 200 | 0.99× | 0.55× |
| `toy_mp` | 1.71× | 1.51× | 300 | 1.40× | 0.28× |
| `workers` | 1.71× | 0.89× | 256 | 1.73× | 0.16× |
| **Median per game** | 1.23× | 1.05× | | 1.73× | 0.40× |

Catanatron GPU training varied between runs. The three original → updated wall
times in seconds were 12.09 → 12.54, 12.77 → 10.24 and 15.38 → 11.77. Each pair
trained on the same 8,485 environment steps.

The shortest games were sensitive to other work on the machine. In a separate
seven-run CPU check, Toy and Territory evaluation improved by 2.00× and 2.22×.
Expedition and Tic Tac Toe training improved by 1.20× and 1.28×. These checks
illustrate the variation. The table keeps the original three-run results.

Using the internal `elapsed_s` timer instead of full CLI time, median training
speedups were 1.30× on CPU and 1.10× on GPU. Median evaluation speedups were
2.33× and 0.88× respectively. GPU startup often takes longer than an entire
small CPU evaluation. Keep small evaluations on CPU.

## What changed since the first pass

[The first pass](mojo-speed.md) parallelized CPU evaluation, batched GPU prediction and
optimized model kernels. The second pass groups simulator requests, reuses identical
public policy inputs within a round on small models, and skips prediction on forced
turns while preserving history and random draws. It also parallelizes Adam after
gradient clipping, reuses transposes and removes padding allocations from narrow
matrix products. Background evaluation can use the batched GPU path.

A separate three-run CPU comparison against `9d28f79` on 14 configs showed a
median speedup of 1.17× for training and 1.38× for evaluation. That subset covered Arena,
Auction, Blackjack, Commitment, Connect Four, Deckbuilder, the three diagnostics,
both poker games, Tic Tac Toe, Toy and Toy MP. Individual measurements varied,
including an Arena training slowdown from 35 ms to 58 ms.

## Workload and correctness

- Each run used two updates, up to two epochs, 512-step collection targets and 512-sample
  minibatches. Games in flight finished normally. One actor ran eight environments
  (two for Catanatron) with eight actor and eight learner threads. Background evaluation
  was off. The candidate used `train.batch_games=true`. No change to model size,
  precision, lag or training targets was needed.
- On all 30 configs the training checkpoint [hash](../../benchmarks/speed/checkpoint_hash.py)
  and environment step count matched the original for each device. The hash covers
  weights, optimizer, moving averages and random state, excluding metadata. CPU and GPU
  training are compared independently.
- Standard evaluations used up to 128 environments, greedy actions and held-out seeds.
  For all 31 cases, both devices reproduced the per-game records including actions,
  across 7,332 games and 117,098 checkpoint decisions per sweep. A close greedy GPU
  decision is checked again on CPU. Different checkpoints and rounding can still
  change which move wins.
- Command order rotated on each repetition. The final GPU evaluation layout
  was timed separately against the same original checkpoints. Timed commands shared
  a machine lock. The sweep includes all local games in the
  [suite manifest](../../benchmarks/suite.toml). It is a throughput test with shorter
  budgets than the full strength benchmark. It excludes the external STS2 placeholder,
  planners and sampled-policy scoring.

## Reproduce

Build each release with `uv run --locked aa build`. Save the original binary from
`067a075` as `target/before` before rebuilding. Use the current checkout’s configs
and adapters for both. Build the two standalone Rust libraries as well.

```sh
cargo build --release --locked --manifest-path games/connect_four/Cargo.toml
cargo build --release --locked --manifest-path games/tic_tac_toe/Cargo.toml
python3 -m benchmarks.speed.suite --baseline target/before --gpu --repeats 3 \
  --lock /tmp/aa-9070.lock >target/suite.jsonl
```

The [comparison script](../../benchmarks/speed/suite.py) emits one JSON line per
game, phase, device and repetition. It exits unsuccessfully on any mismatch.
Use `--games toy hextrade` for a subset. Omit `--gpu` for CPU alone. For larger batches,
use `--eval-envs 500 --eval-seeds 500 --gpu --gpu-embeddings --games deckbuilder`.
For existing checkpoints, run the evaluator directly.

```sh
./alphaarena eval configs/deckbuilder.toml --player runs/deckbuilder --seeds 500 \
  --envs 500 --device gpu --set model.gpu_embeddings=true --record-actions --json target/deck.json
./alphaarena eval configs/hextrade.toml --player runs/hextrade --seeds 512 \
  --envs 512 --device gpu --set model.gpu_embeddings=true --record-actions --json target/hex.json
```
