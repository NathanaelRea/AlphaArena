# AlphaArena

AlphaArena trains reinforcement learning agents for single-player and multiplayer turn-based games.
A simulator describes its entities, fields and legal actions in a schema. AlphaArena builds a transformer
from that schema, trains it with PPO, evaluates it on fixed seeds and tests proposed improvements in
paired games. In multiplayer, one policy can play every seat through self-play.

The native CLI, policy and value network, reverse-mode differentiation, PPO optimizer, training, evaluation,
simulator clients and game tools are written in **Mojo**. The three example games and their shared
simulator library are written in Rust. A small Rust library handles JSON, TOML and operating system
calls. The executable does not require a Python interpreter or PyTorch.

## Build on Linux

Use a Rust toolchain with edition 2024 support, a C linker, GNU Make and `uv`. The integration tests
also use Bash and `jq`. Remote actors use OpenSSL 3's `libcrypto.so.3`.

```bash
make setup       # install Mojo 1.2 and its MAX libraries into .venv with uv
make build       # compile the Rust libraries, game servers and Mojo CLI
./alphaarena --help
make test        # Rust, Mojo and end-to-end CLI tests
make test-learning  # optional 20-update learning regression on CPU
make test-oracles   # build and test the two solved games and their scoring tools
make test-openspiel # test five OpenSpiel games, including poker exploitability
make test-gpu       # optional device parity and optimizer checks
make tools       # game benchmarks, balance tools and Solitaire search report
```

Run commands from this directory so the example configs can find the shared libraries in
`target/release`. Keep the toolchain environment in place for the native Modular runtime libraries.
After changing Rust or Mojo sources, run `make build` again. Use `make -j3 test` to compile tests in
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

After `make setup build`, use the Python standard-library experiment driver with the native CLI.

```bash
uv run alphaarena optimize configs/toy.toml --budget-hours 0.1 --objective win-rate \
  --inference-budget-ms 10 --out runs/toy-opt --updates 2 --games 12
```

The [optimizer guide](docs/optimizer.md) covers screening, independent confirmation,
resuming, deployment and explicitly reviewing a proposed config patch.
See [planning](docs/planning.md), [teacher supervision](docs/teachers.md),
[assistance](docs/assistance.md) and [cross-game validation](docs/cross-game-validation.md)
for the individual experiments and their limits.

## Final scoring

Use validation seeds for tuning. Once you have chosen the settings, hints and checkpoint, score the
full test split with `eval`. A paired comparison can stop early.

```bash
./alphaarena eval configs/toy.toml --player runs/toy/checkpoints/latest.aa --seeds test --json runs/toy/final.json
./alphaarena compare configs/toy.toml --a runs/toy/checkpoints/latest.aa --b reference --seeds test --out runs/toy/final-vs-reference
```

## Track playing strength

The [persistent league](docs/league-history.md) archives checkpoints, tracks Elo against
a fixed roster and tests promotion against the current champion on paired games.
After training a multiplayer run, create a league and evaluate the available checkpoints.

```bash
python3 -m benchmarks.league_history new market --config configs/toy_mp.toml \
    --run runs/market --roster reference --roster random --out runs/market-league.toml
python3 -m benchmarks.league_history tick runs/market-league.toml
```

Open `runs/league-history/market/dashboard.html` for the results. Run `tick` again
to process new checkpoints, or add `--watch 60` to check every minute while training.

## Devices and compatibility

The default `auto` device uses CPU SIMD. To try GPU acceleration, run
`./alphaarena check-gpu --quick` to compare predictions and gradients with the CPU, then pass
`--set train.device=gpu` to training. You can select a device index with `gpu:0` or set
`train.actor_device` and `eval.device` separately. The Mojo GPU kernels accelerate dense projections
and their gradients. Other operations run on the CPU. Per-frame transfers can outweigh the speedup
on small models.

- The native `.aa` checkpoint format stores weights, optimizer state, moving averages and training
  metadata. Old PyTorch `.pt` files cannot be loaded. Keep a multiplayer run's `pool/` alongside its
  checkpoints to retain previous self-play opponents.
- Actors collect complete games in synchronized jobs. PPO training and inference use float32.
  Legacy `model.compile`, `model.bf16` and `model.attention` settings have no effect. Random number
  streams and throughput differ from the earlier implementation.
- External games can use the C ABI, stdio or a Unix socket. The two built-in Mojo games use
  `simulator.kind = "mojo"`. The former Python module interface has been removed.

## Games and commands

| Game | Config | Focus |
|---|---|---|
| [Toy duel](configs/toy.toml) | `configs/toy.toml` | Small single-player CPU runs |
| [Gem market](configs/toy_mp.toml) | `configs/toy_mp.toml` | Two to four players, self-play and opponent snapshots |
| [Deckbuilder](games/deckbuilder) | `configs/deckbuilder.toml` | Card fights, hidden draw order and run-level choices |
| [Solitaire](games/solitaire) | `configs/solitaire.toml` | Klondike, draw one or three, long games and hidden cards |
| [Hextrade](games/hextrade) | `configs/hextrade.toml` | Three or four players, trading and acting-seat perspectives |

Use `./alphaarena COMMAND --help` for options and `--set KEY=VALUE` for config overrides.

### Check individual moves against perfect play

The [oracle benchmarks](docs/oracles.md) grade Tic-Tac-Toe and Connect Four moves
by whether they preserve the best achievable result. They also count missed wins
and failures to block an immediate loss. Replace `reference` with a trained run
directory to evaluate a model on the same validation positions.

```bash
python3 -m benchmarks.oracles build
python3 -m benchmarks.oracles run tic_tac_toe --player reference --split validation --count 60
python3 -m benchmarks.oracles run connect_four --player reference --split validation --count 60
```

### Optional external opponents

The [OpenSpiel adapter](docs/openspiel.md) supports Kuhn poker, Leduc poker, Othello,
checkers and blackjack. In poker, check the chip return and how much an opponent
could gain by playing a best response. Lower exploitability is better. The launcher
installs OpenSpiel in its own environment on first use.

```bash
./alphaarena train configs/kuhn_poker.toml --run-dir runs/kuhn
./alphaarena eval configs/kuhn_poker.toml --player runs/kuhn --sample --opponent reference
games/openspiel/run -m aa_openspiel.exploit configs/kuhn_poker.toml --player runs/kuhn --samples 1000
```

The [Catanatron adapter](docs/catanatron.md) runs independently of Hextrade. Its upstream bots
receive the full game state, so their scores have an information-access caveat. The
[chess adapter](docs/chess.md) supports Stockfish and paired openings with both colours.
Install each adapter separately and check availability in the [transfer suite](docs/transfer.md).

```bash
uv sync --locked --project games/catanatron
uv sync --locked --project games/chess
games/chess/tools/fetch-stockfish.sh
python3 benchmarks/transfer/cli.py status
```

| Commands | Purpose |
|---|---|
| `schema`, `check`, `bench`, `serve` | Inspect and validate a simulator, measure throughput or serve a game out of process |
| `check-gpu` | Compare device predictions and derivatives |
| `train`, `actor`, `checkpoint` | Train, connect remote workers or copy a model with a fresh optimizer |
| `eval`, `compare`, `league` | Score a player, run a paired sequential test or fit round-robin ratings |
| `sweep`, `plateau`, `report`, `trial` | Search settings, detect stalled training, review mistakes and test a proposed change |
| `teacher-collect`, `teacher-check`, `teacher-rank`, `teacher-select`, `clone`, `distill-compare` | Label demonstrations, rank teachers, choose states to label and train students with [teachers](docs/teachers.md) |

To add a game, start with the [simulator protocol](docs/protocol.md) and the
[Rust game interface](crates/aa-sim/README.md). Copy a shipped config and run
`./alphaarena check configs/your-game.toml` before training. See the
[architecture](docs/architecture.md), [config reference](docs/config.md) and
[improvement loop](docs/improvement-loop.md) for details. The [original requirements](docs/PRD.md)
and recorded experiments in `docs/results/` describe the project's history.

AlphaArena adapts work from [AlphaDefect](https://github.com/hmty-CHEN/AlphaDefect-Public) under the MIT
license. [NOTICE.md](NOTICE.md) lists the adaptations. The checksummed upstream Python files in
`third_party/alphadefect/` are retained solely for attribution and reference. They are excluded from
the build and never imported.
