# Tic-tac-toe

Tic-tac-toe as an AlphaArena simulator, solved exactly. Two seats, perfect information, no chance
after the reset. It is the smaller of the two games used for oracle evaluation
([docs/oracles.md](../../docs/oracles.md)): small enough that every position can be checked.

## Build and check

This is a standalone Rust package: it has its own `[workspace]` table and `Cargo.lock`, so it builds
without touching the root workspace.

```bash
cargo build --release --locked --manifest-path games/tic_tac_toe/Cargo.toml
cargo test  --release --locked --manifest-path games/tic_tac_toe/Cargo.toml
./alphaarena check configs/tic_tac_toe.toml --games 1000
```

Use `cargo build` (not only `cargo test`) before running AlphaArena: only `build` puts the fresh
library at `games/tic_tac_toe/target/release/libaa_tic_tac_toe.so`, where `configs/tic_tac_toe.toml`
looks for it. The build also writes `tic-tac-toe-server` (protocol section 6) and
`tic-tac-toe-oracle` (below).

The root `Cargo.toml` lists `games/tic_tac_toe` under `exclude`, so `cargo build --workspace` and
`uv run aa test` at the root neither build nor test it; run the commands above (or
`bash benchmarks/oracles/test.sh`, which runs everything for both oracle games).

## Game

| | |
|---|---|
| Seats | 2. Seat 0 plays X and moves first, except in probe games (below). |
| Actions | `mark`: one per empty cell, row by row from the top left. The slot is the cell. |
| End | Three in a row: that seat scores 1. Full board: 0.5 each. |
| Frame | `board` (marks made; whether the acting seat plays X) and 9 `cell` entities (`col`, `row`, `owner` relative to the acting seat). |
| Hints | Action fields `win` and `loses` (the move wins at once; the move lets the other seat win at once), hint group `tactics`. `configs/tic_tac_toe.toml` switches the group off. |
| Reference bot | Perfect play. Among result-keeping moves it takes a win in one, does not hand over a win in one when that can be put off, and otherwise varies with the seed. Nothing scores above 0.5 against it. |
| Planning | `sample_hidden` (the same world: nothing is hidden; in a probe game, the same position played on as an ordinary game), `state_key`, `observation_key`. |

### Settings

| Setting | Values | Meaning |
|---|---|---|
| `opening_plies` | 0..4, default 0 | Start after this many seeded random moves. The start is always a **train**-split position that is not over. |
| `probe` | `off`, `train`, `validation`, `test` | Not `off`: a probe game. The game starts in a seeded position of that split, lasts one move, and the oracle grades the move. |
| `probe_min_plies`, `probe_max_plies` | 1..8, defaults 1 and 7 | Marks on the board in probe positions (uniform over the range). |

### Probe games

A probe game asks one question: what do you play here? The position is a function of the seed and the
settings. The seat to move is `seed % 2`, the seat `alphaarena eval` gives the evaluated player by
default, so the evaluated player always makes the decision. After the move the game is over:

- the probed seat scores 1 if the move keeps the position's result, otherwise nobody scores; so the
  mean score of `alphaarena eval --settings probe=test` is the outcome-preserving move accuracy;
- the outcome scalars of the probed seat carry the grade.

| Scalar | Meaning |
|---|---|
| `plies` | Marks on the board at the end (both seats, every game). |
| `probe` | 1 for the seat that made the probed decision. |
| `probe_optimal` | The move kept the result. |
| `probe_decisive` | Some legal move would have given the result away. |
| `probe_value` | The position's result for the mover: 1, 0.5 or 0. |
| `probe_value_loss` | Result given away: 0, 0.5 or 1. |
| `probe_tactical` | A tactical error was possible (a win in one existed, or a loss in one was avoidable). |
| `probe_missed_win` | A win in one existed and was not played. |
| `probe_allowed_loss` | The move let the other seat win at once although some move did not. |
| `probe_ply`, `probe_action` | Marks before the move; the cell marked (0..8). |

## Oracle

`src/board.rs` fills a table with the minimax result of every position on first use; the oracle
(`src/oracle.rs`) reads the win/draw/loss of every legal move from it.

How it was checked: `tests/oracle.rs` compares the table with a second minimax on all 5478 legal
positions (765 up to symmetry, 958 finished), and the Python solver in
`benchmarks/oracles/oracles.py`, written separately, must give the same record as the Rust oracle for
all 4520 unfinished positions (`benchmarks/oracles/tests/test_oracles.py`).

```bash
# Positions as nine cells row by row (x, o, .; x moves first); one JSON record per line.
echo x.o.x.... | games/tic_tac_toe/target/release/tic-tac-toe-oracle solve
# The probe positions of seeds 90000..90009 in the test split.
games/tic_tac_toe/target/release/tic-tac-toe-oracle positions --split test --seeds 90000:10
```

## Splits

Every position belongs to one of train (60%), validation (20%) and test (20%), by a fixed hash of the
position that is the same for its eight rotations and reflections. The empty board is train. The game
is small: the test split holds roughly 900 of the 4520 unfinished positions (about 120 up to
symmetry), so a few hundred probes already repeat positions; reports give the number of distinct ones. Openings (`opening_plies`)
only ever start a game in a train position; probes take positions of the split asked for. Play can
still pass through a held-out position: the split governs where games start and what may be used for
tuning, not what self-play may visit.
