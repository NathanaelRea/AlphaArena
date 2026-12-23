# AlphaArena CLI guide

See [automated playtesting](automated-playtesting.md) for the end-to-end `playtest` command,
counterfactuals, paired rule trials, populations, hardware selection and transfer studies.


## Build on Linux

Install [uv](https://docs.astral.sh/uv/) and run commands from the repository root.
The first run installs Mojo and MAX, downloads a minimal stable Rust toolchain via rustup
if needed, and compiles the native programs. The build uses the system `cc` driver. If it is
missing, uv downloads Zig on demand and caches it separately from the project.
The integration tests also use Bash and `jq`. Remote actors use OpenSSL 3's
`libcrypto.so.3`.

```bash
uv run alphaarena --help
uv run alphaarena check configs/toy.toml
uv run aa build          # prebuild the native CLI, game libraries and servers for ./alphaarena
uv run aa test           # Rust, Mojo and end-to-end CLI tests
uv run aa test-learning  # optional 20-update learning regression on CPU
uv run aa test-oracles   # build and test the two solved games and their scoring tools
uv run aa test-openspiel # test five OpenSpiel games, including poker exploitability
uv run aa test-gpu       # optional device parity and optimizer checks
uv run aa tools          # game benchmarks, balance tools and Solitaire search report
```

Run commands from this directory so the example configs can find the shared libraries in
`target/release`. Keep the toolchain environment in place for the native Modular runtime libraries.
`uv run alphaarena` checks for source changes automatically. Use `uv run aa -j3 test` to compile tests in
parallel on machines with enough memory.

## Train and evaluate a policy

Start with the small Mojo card duel. This example trains for 20 updates on the CPU.

```bash
./alphaarena check configs/toy.toml
./alphaarena train configs/toy.toml --run-dir runs/toy --set train.total_updates=20
./alphaarena eval configs/toy.toml --player runs/toy --csv runs/toy/heldout.csv
./alphaarena eval configs/toy.toml --player reference
./alphaarena compare configs/toy.toml --a runs/toy --b random --out runs/toy/vs-random
```

The run directory holds the resolved configuration and session history in `run.json`, one record per
update in `metrics.jsonl`, background evaluations in `eval.jsonl`, and saved models in `checkpoints/`
and `best/`. Evaluation uses the moving average weights by default. Resume with an absolute target
version, or add `--run-dir` to continue in a separate directory.

```bash
./alphaarena train configs/toy.toml --resume runs/toy --set train.total_updates=30
./alphaarena train configs/toy_mp.toml --run-dir runs/market --set train.total_updates=3
./alphaarena league configs/toy_mp.toml --players runs/market reference random --games 12
```

## Optimize within a budget

Use the Python standard-library experiment driver with the native CLI.

```bash
uv run alphaarena optimize configs/toy.toml --budget-hours 0.1 --objective win-rate \
  --inference-budget-ms 10 --out runs/toy-opt --updates 2 --games 12
```

The [optimizer guide](optimizer.md) covers screening, independent confirmation,
resuming, deployment and explicitly reviewing a proposed config patch.
See [planning](planning.md), [teacher supervision](teachers.md),
[assistance](assistance.md) and [cross-game validation](cross-game-validation.md)
for the individual experiments and their limits.

## Final scoring

Use validation seeds for tuning. Once you have chosen the settings, hints and checkpoint, score the
full test split with `eval`. A paired comparison can stop early.

```bash
./alphaarena eval configs/toy.toml --player runs/toy/checkpoints/latest.aa --seeds test --json runs/toy/final.json
./alphaarena compare configs/toy.toml --a runs/toy/checkpoints/latest.aa --b reference --seeds test --out runs/toy/final-vs-reference
```

## Track playing strength

The [persistent league](league-history.md) archives checkpoints, tracks Elo against
a fixed roster and tests promotion against the current champion on paired games.
After training a multiplayer run, create a league and evaluate the available checkpoints.

```bash
python3 -m benchmarks.league_history new market --config configs/toy_mp.toml \
    --run runs/market --roster reference --roster random --out runs/market-league.toml
python3 -m benchmarks.league_history tick runs/market-league.toml
```

Open `runs/league-history/market/dashboard.html` for the results. Run `tick` again
to process new checkpoints, or add `--watch 60` to check every minute while training.

## How much does search help in Solitaire?

On **500 draw-three Klondike deals**, a trained agent won **77** games (15.4%). A separate search player won **169** (33.8%). Each card below represents one deal, grouped by outcome.

![Search alone won 112 deals, both players won 57, the agent alone won 20 and neither won 311.](images/solitaire.svg)

The search player tried moves across eight possible arrangements of the hidden cards, using a scripted bot to play ahead. It spent more computation per move. The [original experiment](results/solitaire-improvements.md) used the earlier Python implementation. Its checkpoint is incompatible with the current Mojo engine.

[Solitaire rules and strategy](../games/solitaire/README.md) · [Planning with hidden information](planning.md)

## Devices and compatibility

Mojo includes GPU kernels only when it detects a supported accelerator at build time.
If you add a GPU after a CPU-only build, remove `target/release/alphaarena` and run
`uv run aa build` again.

The default `auto` device uses CPU SIMD. To train on a GPU, run `./alphaarena check-gpu --quick` to
compare predictions and gradients with the CPU, then pass `--set train.device=gpu` to training. The
learner then runs the transformer and the policy head for each minibatch on the device. This is
about 3 times faster for games with many tokens per frame (hextrade, Catanatron), 1.2 to 1.7 times
for mid-sized board games, and slower for small games; the [measurements](results/gpu-training.md)
list every game and say when to set `train.actor_device=gpu` as well.
You can select a device index with `gpu:0`. Each GPU process reserves a fixed amount of device
memory, set by `train.device_memory_mb` and `train.actor_device_memory_mb`.

With multiple active games, `eval` runs checkpoint predictions in parallel on the CPU by default.
Use `--device gpu` (or `eval.device = "gpu"`) to batch the evaluated player's turns on the GPU.
For example, to evaluate a Solitaire run on 256 seeds, run
`./alphaarena eval configs/solitaire.toml --player runs/solitaire --seeds 256 --envs 128 --device gpu`.
See the [evaluation and training timings](results/mojo-speed.md) and
[game-by-game comparisons](results/mojo-suite.md) for the effect of batching.
Small models can be faster on the CPU.
Close greedy decisions on the GPU are checked again on the CPU. Floating-point rounding can
still change actions. Single-game evaluation, opponents, planners, teachers and cloning use
the CPU. The separate background evaluator uses `eval.background_device` and up to
`eval.background_threads` CPU threads.

For simulators running over a pipe, try `--set train.batch_games=true`. This groups resets,
frame reads, reference moves and game steps across environments, including multiplayer games.
It is most useful when the per-call cost is high compared with a single model prediction.

- The native `.aa` checkpoint format stores weights, optimizer state, moving averages and training
  metadata. Old PyTorch `.pt` files cannot be loaded. Keep a multiplayer run's `pool/` alongside its
  checkpoints to retain previous self-play opponents.
- Actors collect complete games. The default uses synchronous collection and float32.
  See [model options](config.md#model-the-network) for mixed precision, GPU embeddings and the
  device value head. GPU Adam, batched simulation and overlapped collection are opt-in training
  settings. Keep `inflight/` with a pipelined checkpoint to resume its queued job.
- External games can use the C ABI, stdio or a Unix socket. The two built-in Mojo games use
  `simulator.kind = "mojo"`. The former Python module interface has been removed.

## Games and commands

| Game | Config | Focus |
|---|---|---|
| [Toy duel](../configs/toy.toml) | `configs/toy.toml` | Small single-player CPU runs |
| [Gem market](../configs/toy_mp.toml) | `configs/toy_mp.toml` | Two to four players, self-play and opponent snapshots |
| [Deckbuilder](../games/deckbuilder) | `configs/deckbuilder.toml` | Card fights, hidden draw order and run-level choices |
| [Solitaire](../games/solitaire) | `configs/solitaire.toml` | Klondike, draw one or three, long games and hidden cards |
| [Hextrade](../games/hextrade) | `configs/hextrade.toml` | Three or four players, trading and acting-seat perspectives |
| [Chess](../games/chess) | `configs/chess.toml` | Two seats, held-out opening pairs and a Stockfish reference ladder |

Use `./alphaarena COMMAND --help` for options and `--set KEY=VALUE` for config overrides.

### Check individual moves against perfect play

The [oracle benchmarks](oracles.md) grade Tic-Tac-Toe and Connect Four moves
by whether they preserve the best achievable result. They also count missed wins
and failures to block an immediate loss. Replace `reference` with a trained run
directory to evaluate a model on the same validation positions.

```bash
python3 -m benchmarks.oracles build
python3 -m benchmarks.oracles run tic_tac_toe --player reference --split validation --count 60
python3 -m benchmarks.oracles run connect_four --player reference --split validation --count 60
```

### Optional external opponents

The [OpenSpiel adapter](openspiel.md) supports Kuhn poker, Leduc poker, Othello,
checkers and blackjack. In poker, check the chip return and how much an opponent
could gain by playing a best response. Lower exploitability is better. The launcher
installs OpenSpiel in its own environment on first use.

```bash
./alphaarena train configs/kuhn_poker.toml --run-dir runs/kuhn
./alphaarena eval configs/kuhn_poker.toml --player runs/kuhn --sample --opponent reference
games/openspiel/run -m aa_openspiel.exploit configs/kuhn_poker.toml --player runs/kuhn --samples 1000
```

The [Catanatron adapter](catanatron.md) runs independently of Hextrade. Its upstream bots
receive the full game state, so their scores have an information-access caveat. Install it
separately. [Chess](chess.md) is built with the other Rust games; its Stockfish reference
bot is an optional download. Check availability in the [transfer suite](transfer.md).

```bash
uv sync --locked --project games/catanatron
games/chess/tools/fetch-stockfish.sh
python3 benchmarks/transfer/cli.py status
```

| Commands | Purpose |
|---|---|
| `playtest`, `solve`, `optimize` | Run a budgeted playtest, select and audit a player or compare training recipes |
| `schema`, `check`, `bench`, `serve` | Inspect and validate a simulator, measure throughput or serve a game out of process |
| `check-gpu` | Compare device predictions and derivatives |
| `train`, `actor`, `checkpoint` | Train, connect remote workers or copy a model with a fresh optimizer |
| `eval`, `compare`, `league` | Score a player, run a paired sequential test or fit round-robin ratings |
| `sweep`, `plateau`, `report`, `trial` | Search settings, detect stalled training, review mistakes and test a proposed change |
| `teacher-collect`, `teacher-check`, `teacher-rank`, `teacher-select`, `clone`, `distill-compare` | Label demonstrations, rank teachers, choose states to label and train students with [teachers](teachers.md) |

To add a game, start with the [simulator protocol](protocol.md) and the
[Rust game interface](../crates/aa-sim/README.md). Copy a shipped config and run
`./alphaarena check configs/your-game.toml` before training. See the
[architecture](architecture.md), [config reference](config.md) and
[improvement loop](improvement-loop.md) for details. The [original requirements](PRD.md)
and recorded experiments in `docs/results/` describe the project's history.
