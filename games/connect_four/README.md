# Connect Four

Standard Connect Four (7 columns, 6 rows, four in a row wins, a full board is a draw) as an AlphaArena
simulator, with an exact solver. Two seats, perfect information, no chance after the reset. It is the
larger of the two games used for oracle evaluation ([docs/oracles.md](../../docs/oracles.md)).

## Build and check

This is a standalone Rust package: it has its own `[workspace]` table and `Cargo.lock`, so it builds
without touching the root workspace.

```bash
cargo build --release --locked --manifest-path games/connect_four/Cargo.toml
cargo test  --release --locked --manifest-path games/connect_four/Cargo.toml
./alphaarena check configs/connect_four.toml --games 1000
```

Use `cargo build` (not only `cargo test`) before running AlphaArena: only `build` puts the fresh
library at `games/connect_four/target/release/libaa_connect_four.so`, where `configs/connect_four.toml`
looks for it. The build also writes `connect-four-server` (protocol section 6) and
`connect-four-oracle` (below).

The root `Cargo.toml` lists `games/connect_four` under `exclude`, so `cargo build --workspace` and
`uv run aa test` at the root neither build nor test it; run the commands above (or
`bash benchmarks/oracles/test.sh`, which runs everything for both oracle games).

## Game

| | |
|---|---|
| Seats | 2. Seat 0 plays the first stone, except in probe games (below). |
| Actions | `drop`: one per column that is not full, left to right. The slot is the cell the stone lands on. |
| End | Four in a row: that seat scores 1. Full board: 0.5 each. |
| Frame | `board` (stones played; whether the acting seat plays the first stone) and 42 `cell` entities (`col`, `row`, `owner` relative to the acting seat, `playable`). |
| Hints | Action fields `win` and `loses` (the move wins at once; the move lets the other seat win at once), hint group `tactics`. `configs/connect_four.toml` switches the group off. |
| Reference bot | One-move tactics: win, else block, else do not hand over a win, else the move that makes the most threats nearest the centre. Not exact. |
| Planning | `sample_hidden` (the same world: nothing is hidden; in a probe game, the same position played on as an ordinary game), `state_key`, `observation_key`. |

### Settings

| Setting | Values | Meaning |
|---|---|---|
| `opening_plies` | 0..16, default 0 | Start after this many seeded moves (half the reference bot's, half random). The start is always a **train**-split position that is not over. |
| `probe` | `off`, `train`, `validation`, `test` | Not `off`: a probe game. The game starts in a seeded position of that split, lasts one move, and the oracle grades the move. |
| `probe_min_plies`, `probe_max_plies` | 1..40, defaults 10 and 36 | Stones on the board in probe positions (uniform over the range). |

### Probe games

A probe game asks one question: what do you play here? The position is a function of the seed and the
settings. The seat to move is `seed % 2`, the seat `alphaarena eval` gives the evaluated player by
default, so the evaluated player always makes the decision. After the move the game is over:

- the probed seat scores 1 if the move keeps the position's result, otherwise nobody scores; so the
  mean score of `alphaarena eval --settings probe=test` is the outcome-preserving move accuracy;
- the outcome scalars of the probed seat carry the grade.

| Scalar | Meaning |
|---|---|
| `plies` | Stones on the board at the end (both seats, every game). |
| `probe` | 1 for the seat that made the probed decision. |
| `probe_optimal` | The move kept the result. |
| `probe_decisive` | Some legal move would have given the result away. |
| `probe_value` | The position's result for the mover: 1, 0.5 or 0. |
| `probe_value_loss` | Result given away: 0, 0.5 or 1. |
| `probe_tactical` | A tactical error was possible (a win in one existed, or a loss in one was avoidable). |
| `probe_missed_win` | A win in one existed and was not played. |
| `probe_allowed_loss` | The move let the other seat win at once although some move did not. |
| `probe_ply`, `probe_action` | Stones before the move; the column played (0-based). |

## Solver and oracle

`src/solver.rs` is an exact solver in the design of Pascal Pons' solver
(<http://blog.gamesolver.org>): negamax with alpha-beta on bitboards, a transposition table (64 MB
per thread, allocated on first use), no moves under an opponent's winning cell, threat-count move
ordering, and null-window searches. The oracle (`src/oracle.rs`) asks it for the win/draw/loss of
every legal move.

How it was checked:

- against plain minimax on 300 random late positions (`tests/oracle.rs`);
- against 3000 positions sampled from John Tromp's 8-ply database (UCI "Connect-4" data set): all
  agree (a one-off check; the data is not in the repository);
- the empty board: column 4 wins, columns 3 and 5 draw, the others lose, as known since Allis (1988).
  That solve takes about five minutes; `cargo test --release -- --ignored` repeats a part of it.

Cost: positions with 16 or more stones solve in about a millisecond, 12 to 15 stones about 10 ms, 8 to
11 stones 0.05 to 0.6 s, and it grows steeply below that (there is no opening book).

```bash
# Positions as the moves played, columns 1..7; one JSON record per line (docs/oracles.md).
echo 4453 | games/connect_four/target/release/connect-four-oracle solve
# The probe positions of seeds 90000..90009 in the test split.
games/connect_four/target/release/connect-four-oracle positions --split test --seeds 90000:10
```

## Splits

Every position belongs to one of train (60%), validation (20%) and test (20%), by a fixed hash of the
position that is the same for its mirror image. The empty board is train. Openings (`opening_plies`)
only ever start a game in a train position; probes take positions of the split asked for. Play can
still pass through a held-out position: the split governs where games start and what may be used for
tuning, not what self-play may visit.
