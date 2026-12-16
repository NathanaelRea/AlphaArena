# AlphaArena

AlphaArena trains reinforcement-learning agents for turn-based games, single-player or multiplayer,
against any simulator that speaks its protocol. The simulator describes its game once, in a schema; AlphaArena
builds the network from that schema, trains it with PPO (one network plays every seat of a multiplayer game,
through self-play), evaluates it on fixed held-out seeds, and runs an improvement loop that finds likely
mistakes and tests proposed hints with a paired statistical test.

It grows out of [AlphaDefect](https://github.com/hmty-CHEN/AlphaDefect-Public) (MIT), which reached expert
play in Slay the Spire 2; AlphaArena keeps its training details and moves everything game-specific behind the
schema. Adapted code is listed in [NOTICE.md](NOTICE.md).

- [docs/PRD.md](docs/PRD.md): what it is for and the requirements
- [docs/protocol.md](docs/protocol.md): the simulator protocol (schema, frames, in-process and out-of-process calls)
- [docs/architecture.md](docs/architecture.md): how the code is laid out
- [docs/config.md](docs/config.md): every config key
- [docs/improvement-loop.md](docs/improvement-loop.md): plateau, report, hint trial, decision

## Example games

Three games in Rust on the shared simulator crate [`crates/aa-sim`](crates/aa-sim), loaded in-process through
PyO3. Each has snapshots, deterministic seeds, a scripted reference bot, JSON frames and a native
out-of-process server, and a config in `configs/`.

| Game | Config | What it tests |
|---|---|---|
| [deckbuilder](games/deckbuilder) | `configs/deckbuilder.toml` | a short single-player run of card fights with original cards and enemies: hidden draw order, randomness, run-level choices (the stepping stone to Slay the Spire 2) |
| [solitaire](games/solitaire) | `configs/solitaire.toml` | Klondike, draw 1 and draw 3: hidden cards, long games |
| [hextrade](games/hextrade) | `configs/hextrade.toml` | an original hex trading game for 3 or 4 players: self-play, trading between players, every frame from the acting seat's view |

Two tiny pure-Python games are for tests and quick CPU runs: `configs/toy.toml` (a card duel) and
`configs/toy_mp.toml` (a 2 to 4 player gem market).

## Install

Linux, Python 3.12 (uv installs it), and a Rust toolchain (`cargo`) to build the example games.

```bash
uv sync                          # Python deps, the three games (built with maturin), PyTorch from the ROCm 7.1 index
uv run alphaarena check-gpu      # is the GPU used, and which features work on it (bf16, SDPA, compile)
```

PyTorch comes from PyTorch's ROCm wheel index (`torch==2.10.0+rocm7.1`, pinned in `pyproject.toml`); the ROCm
runtime ships in the wheel. Everything also runs on the CPU. The code runs on CUDA too, but an Nvidia machine
needs `pyproject.toml` pointed at a CUDA wheel index instead of the ROCm one (`torch`, and no `triton-rocm`); that
is not set up yet. After changing a game's Rust code:
`uv sync --reinstall-package aa-deckbuilder` (or `aa-solitaire`, `aa-hextrade`).

Always run through uv: `uv run alphaarena ...`, `uv run pytest`.

## Commands

Every command takes `--help`; those with a CONFIG also take `--set KEY=VALUE` overrides (docs/config.md).

| Command | What it does |
|---|---|
| `alphaarena schema CONFIG` | validate a simulator's schema; print its hash and a summary |
| `alphaarena check CONFIG` | play random games and check every frame, seats and scores, binary/JSON parity, determinism, snapshots |
| `alphaarena bench CONFIG [--hints]` | simulator steps per second, AlphaArena's overhead per step, lookahead hint cost |
| `alphaarena serve CONFIG --socket PATH \| --stdio` | serve a simulator out of process (protocol section 6) |
| `alphaarena check-gpu` | check the GPU (ROCm or CUDA) and benchmark the model on it |
| `alphaarena train CONFIG [--run-dir DIR] [--resume DIR\|CKPT]` | train with PPO: actor processes, learner, background evaluator, checkpoints |
| `alphaarena actor CONFIG --connect HOST:PORT --token-file F` | actors on a second machine feeding a learner |
| `alphaarena eval CONFIG --player CKPT\|random\|reference` | play held-out seeds; win rate, mean score, per-seed CSV |
| `alphaarena compare CONFIG --a P --b P` | paired comparison of two players or configs on the same seeds (SPRT) |
| `alphaarena sweep CONFIG` | short trainings over a grid or random sample of settings; writes the winning config |
| `alphaarena league CONFIG --players P ...` | round-robin tables of checkpoints and bots with Elo ratings |
| `alphaarena plateau RUN` | has training stopped improving? |
| `alphaarena report CONFIG --checkpoint CKPT` | a checkpoint's likely mistakes, ranked, with readable replays |
| `alphaarena trial CONFIG --checkpoint CKPT --name N --set K=V` | train with and without a proposed hint, compare, decide |

## Quickstart

On the toy duel, on the CPU (the toy config trains on the CPU):

```bash
uv run alphaarena check configs/toy.toml                                  # the simulator keeps the protocol
uv run alphaarena train configs/toy.toml --run-dir runs/toy --set train.time_limit_minutes=1
uv run alphaarena eval configs/toy.toml --player runs/toy --csv runs/toy/heldout.csv
uv run alphaarena eval configs/toy.toml --player reference                # the scripted bot, for scale
uv run alphaarena compare configs/toy.toml --a runs/toy --b random --out runs/toy/vs-random
```

`train` prints a progress line every 10 seconds and writes `runs/toy/`: `metrics.jsonl` (one line per update),
`eval.jsonl` (the background evaluator on held-out seeds), `checkpoints/`, `best/`, `run.json` (config, schema
hash, git commit, seeds). A minute is enough for the network to beat random play clearly and to come close to
the reference bot. `eval` plays the held-out seeds greedily with the EMA weights; `compare` plays both sides on
the same seeds and stops as soon as the test decides.

Multiplayer works the same way, with self-play against past snapshots and the reference bot:

```bash
uv run alphaarena train configs/toy_mp.toml --run-dir runs/toy_mp --set train.time_limit_minutes=1
uv run alphaarena eval configs/toy_mp.toml --player runs/toy_mp            # one seat (rotating) against reference bots
uv run alphaarena league configs/toy_mp.toml --players runs/toy_mp reference random   # Elo over the run's checkpoints
```

The example games train on the GPU with the same commands (`configs/deckbuilder.toml` and the others).

### Final scoring

Use the default validation seeds to choose settings, hints and checkpoints. Once those choices are
fixed, score the chosen checkpoint on the reserved test seeds. Each shipped config reserves 90,000
through 92,399, giving equal turns to each seat in three- and four-player games with fixed player counts.

```bash
uv run alphaarena eval configs/toy.toml --player runs/toy/checkpoints/latest.pt --seeds test --json runs/toy/final.json
uv run alphaarena compare configs/toy.toml --a runs/toy/checkpoints/latest.pt --b reference --seeds test --out runs/toy/final-vs-reference
```

Use `eval` for the full test score. The paired comparison can stop early. If you tune the model using
these results, reserve a fresh range for the next final score.

## Plugging in a new game

A simulator is a shared library (or, as a fallback, a process) that returns its schema and steps many games
in batches, writing each decision point as a frame of entities and legal actions. No Python is needed: write
the simulator, a config file, and train.

1. Read [docs/protocol.md](docs/protocol.md): the schema (entity types, fields, actions, settings, seats), the
   frame layout, and the calls.
2. In Rust, start from [crates/aa-sim/README.md](crates/aa-sim/README.md): the crate supplies frames, batching,
   snapshots, errors and all three bindings, and a game supplies its rules, schema and encoder.
   `games/deckbuilder` is the single-player template, `games/hextrade` the multiplayer one. Other languages
   implement the C interface (protocol section 5.3) or the socket protocol (section 6).
3. Write `configs/<game>.toml` (start from a shipped one; docs/config.md has every key) and run
   `uv run alphaarena check configs/<game>.toml` until it passes.
4. Train: `uv run alphaarena train configs/<game>.toml`.

## What's next

The framework is implemented through milestone M6 of the PRD. The runs that need GPU time come next:

- M3: an hour of training per example game on the RX 9070 XT, beating random play (hextrade: the reference
  bots): `uv run alphaarena train configs/deckbuilder.toml` (each game's config stops after 60 minutes), and the
  same for `solitaire` and `hextrade`
- M4: the settings sweep on the deckbuilder, a baseline run of its winner, and a rating league on hextrade
  (`uv run alphaarena league configs/hextrade.toml --players RUN reference random`)
- M5: the lookahead hint trial against the M4 baseline
- M6: one full pass of the improvement loop (report, proposed hint, trial, decision)

The M4 to M6 commands are in [docs/improvement-loop.md](docs/improvement-loop.md).

Then Slay the Spire 2 (M7 to M9): a schema encoder in AlphaDefect's headless engine, a first long run for the
Ironclad, and the benchmark against AlphaDefect's per-seed results (PRD section 8).
