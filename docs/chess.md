# Chess: a Rust simulator with an external reference engine

Chess is a native AlphaArena game: its rules are a Rust crate (`games/chess/`) on the shared
simulator crate [`aa-sim`](../crates/aa-sim/README.md), loaded in-process through the C interface
like the other example games. Its strong reference opponent is existing software,
[Stockfish](https://stockfishchess.org) over UCI, which is optional.

| Piece | Where |
|---|---|
| Game config | `configs/chess.toml` |
| Simulator (crate `aa-chess`) | `games/chess/`, built to `target/release/libaa_chess.so` |
| Tools (`openings`, `evaluate`, `match`) | `target/release/chess-tool` |
| Rules and simulator tests | `cargo test -p aa-chess` |
| Native integration tests | `tests/test_chess.py` |

## 1. Setup

```bash
uv run aa build                               # the library, chess-server and chess-tool, with every other game
games/chess/tools/fetch-stockfish.sh     # optional: official Stockfish 17.1 into target/stockfish/
```

**Stockfish** is needed only when a game asks for it (`reference = "stockfish"` or
`analysis_nodes > 0`). The binary is looked up in this order: `$AA_CHESS_STOCKFISH`,
`target/stockfish/stockfish` (under `$AA_CHESS_ROOT`, the working directory, or the repository the
library was built in), then `stockfish` on `PATH`. An explicit path that does not exist is an error.
The hash table is 16 MB; `$AA_CHESS_STOCKFISH_HASH_MB` changes it. A game that needs Stockfish and
cannot find it fails at its reset with that message. Without Stockfish, use the built-in bot:

```bash
./alphaarena check configs/chess.toml --set settings.train.reference=greedy --set settings.eval.reference=greedy
```

One Stockfish process is started per thread that searches at the same moment, in whichever process
runs the games (each actor has its own), and they stop with that process.

## 2. Commands

```bash
./alphaarena schema configs/chess.toml
./alphaarena check configs/chess.toml --games 24 --json -          # frames, JSON parity, replay, snapshots, bot
./alphaarena check-determinism configs/chess.toml --games 4 --snapshot-tests 4 --json -
./alphaarena bench configs/chess.toml --envs 16 --seconds 3 --json -
./alphaarena eval configs/chess.toml --player random --seeds 200 --json -      # against the reference bot
./alphaarena eval configs/chess.toml --player reference --seeds 200 --json -
./alphaarena train configs/chess.toml --run-dir runs/chess
./alphaarena eval configs/chess.toml --player runs/chess --seeds 200 --json -
./alphaarena eval configs/chess.toml --player rollout:runs/chess --seeds 20 --json -   # fair planning

cargo test -p aa-chess                         # rules (perft), frames, results, bots, the pipe server
python3 -m unittest tests/test_chess.py        # native integration
```

Read the **`score`** of an evaluation (win 1, draw 0.5, loss 0), not `win_rate`: `win_rate` and its
`ci95` count wins only, and chess has many draws.

## 3. The game

- **Seats.** Two, fixed. Seat 0 is White, seat 1 is Black. One network plays both.
- **Perspective.** Every frame is drawn for the seat to play. For Black the ranks are mirrored and the
  files kept, so the seat to play always moves up the board and kingside stays kingside.
- **End of game.** Checkmate wins (scores 1 / 0). Draws score 0.5 each and are automatic, as in engine
  matches: stalemate, insufficient material, the third occurrence of a position, 100 plies without a
  capture or pawn move, and the `max_plies` cap (counted from the opening position). A capped game
  is an adjudicated draw, not a chess result; the `capped` scalar reports how often it happens.
- **Hidden information.** None. `sample_hidden` is declared and leaves the game as it is (the only
  world the seat to play considers possible is the real one), so fair planners
  (`rollout:CHECKPOINT`, `docs/planning.md`) run without special cases.

### Schema

| Entity | Count | Fields |
|---|---|---|
| `board` | 1 | `is_white`, `ply`, `plies_left`, `halfmove_clock`, `repetitions`, `in_check`, `own_castle_k`, `own_castle_q`, `opp_castle_k`, `opp_castle_q`, `ep_file`, `material`\* |
| `piece` | up to 32, id = pawn … king | `own`, `file`, `rank`, `attackers`\*, `defenders`\*, `mobility`\* |

One action type, `move(piece, captured)`: the `piece` slot points at the piece that moves and the
optional `captured` slot at the piece it takes (for en passant, the pawn, not the empty square).
Castling is the king's move. Action fields: `to_file`, `to_rank`, `promotion`, `gives_check`\*,
`to_attacked`\*. At most 256 actions (chess never has more than 218).

\* Hint fields. Their groups are `material`, `attacks` and `previews`; switch them off with
`[hints] disable_groups` to measure what they are worth.

Capabilities: `deterministic_seed`, `snapshot_restore`, `reference_bot`, `json_frames`, `describe`,
`sample_hidden`, `state_key`, `observation_key`, `heuristic_value` (material only, no search).
`terminal_proof` is not declared.

Outcome scalars, per seat: `plies`, `checkmate`, `draw`, `capped`, `acpl`, `analysed_moves`
(section 6).

### Settings

| Setting | Values | Default | Meaning |
|---|---|---|---|
| `opening` | `startpos`, `train`, `heldout` | `startpos` | Opening book (section 5). |
| `random_plies` | 0–16 | 0 | Uniformly random plies after the book line. |
| `max_plies` | 2–1000 | 300 | Draw adjudication. Keep `eval.max_steps` above it. |
| `reference` | `greedy`, `stockfish` | `greedy` | The reference bot (section 4). |
| `reference_nodes` | 1–10^8 | 1000 | Stockfish's node budget per move. |
| `reference_random_pct` | 0–100 | 0 | Percent of the bot's moves played uniformly at random. |
| `analysis_nodes` | 0–10^8 | 0 | Above 0: Stockfish scores every move for `acpl` (section 6). |

The bot and analysis settings do not change the rules, so they are not model inputs.

## 4. Reference bots

`alphaarena`'s `reference` player and the reference seats of self-play are whatever the game's
settings say, so one config gives a ladder of opponents:

- **`stockfish`**: Stockfish limited by **nodes**, on one thread, with a 16 MB hash table that is
  cleared before every search (`ucinewgame`). A move depends only on the position, its history and
  the budget: not on the clock, the machine or earlier searches. `alphaarena check` replays such
  games and requires identical results.
- **`greedy`**: built in, no engine. One ply: mates when it can, otherwise wins material, avoids
  attacked squares and prefers checks. Ties break by a hash of the seed.
- **`reference_random_pct`** weakens either bot. Which moves are random is a hash of the seed, the
  ply and the position, so games still replay exactly.

Stockfish's own `Skill Level` and `UCI_LimitStrength` are not used: they draw from an unseeded
random generator and games would not replay.

Measured strength (Stockfish 17.1, held-out book, `random_plies = 2`, 50 opening pairs = 100 games,
score of the row bot; `chess-tool match --a ROW --b COLUMN --pairs 50 --random-plies 2`):

| Bot | vs `random` | vs `greedy` |
|---|---|---|
| `stockfish:100:90` (100 nodes, 90 % random moves) | 0.63 | 0.04 |
| `stockfish:100:75` | 0.81 | 0.09 |
| `stockfish:100:50` | 0.96 | 0.44 |
| `stockfish:100:25` | – | 0.78 |
| `greedy` | 0.97 | – |
| `stockfish:100` | 1.00 | 1.00 |
| `stockfish:1` | – | 1.00 |

A hundred games leave a standard error of up to 0.05, and the weakened rows swing with the seeds:
over 400 games `stockfish:100:50` scores 0.35 against `greedy`.

`stockfish:1000` scores 0.945 against `stockfish:100`. An unweakened Stockfish wins every game
against a beginner even at one node, so the config trains against 100 nodes with 50–90 % random
moves and evaluates against 75 %. Through AlphaArena (`eval --seeds 200`, default
`[settings.eval]`): a random player scores 0.17 against the reference bot and 0.485 against a
random player; the reference bot scores 0.49 against itself. Raise the bar as the network improves:

```bash
./alphaarena eval configs/chess.toml --player runs/chess --seeds 200 \
    --set settings.eval.reference_random_pct=25 --set settings.eval.reference_nodes=1000
```

## 5. Held-out opening pairs

`games/chess/src/openings.rs` holds two books of named lines: `train` (24 lines) and
`heldout` (18 lines). No held-out start position is a training start position or lies on a
training line, and the reverse; the crate's tests check this by position, so transpositions count.

- The opening is chosen by `seed // 2`: line `(seed // 2) mod book size`, then `random_plies`
  random plies drawn from `seed // 2`.
- AlphaArena evaluates seat `seed mod 2`, and seat 0 is White.

So seeds `2k` and `2k + 1` are an **opening pair**: the same position, with the evaluated player
once as White and once as Black. An unbalanced opening costs one game and gives it back in the
other. Evaluate an even number of consecutive seeds starting at an even seed (the default seed
ranges do).

`[settings.train]` uses the `train` book and `[settings.eval]` the `heldout` book, so validation
and test games start from positions no training game started from. With `random_plies = 0` and two
deterministic players there are only 36 distinct games (18 lines × 2 colours); `random_plies = 2`
in `[settings.eval]` makes the pairs differ.

```bash
target/release/chess-tool openings --book heldout                               # the lines
target/release/chess-tool openings --book heldout --seeds 0 8 --random-plies 2  # what each seed plays
```

## 6. Position evaluation

Three levels, from cheap to exact:

1. **`heuristic_value`** (capability): each seat's expected score from material alone. For
   depth-limited search (`beam`, value leaves); it is not Stockfish.
2. **Move analysis in games** (`analysis_nodes > 0`): after every move, Stockfish scores the
   new position with that node budget. A move's loss is the score before it minus the score after
   it, in centipawns for the mover, never below 0; scores are clamped to ±1000 and a mate in `n`
   counts as 1000 − `n`. Each seat's mean is the `acpl` outcome scalar and the number of moves `analysed_moves`,
   so `alphaarena eval` reports the evaluated seat's average centipawn loss with no extra tooling:

   ```bash
   ./alphaarena eval configs/chess.toml --player runs/chess --seeds 40 \
       --set settings.eval.analysis_nodes=10000 --json - | jq '.score, .scalars.acpl'
   ```

   It costs one search per ply, so keep it out of training.
3. **Positions** (tool): fixed-budget scores for FENs, an EPD file or a book. One JSON line per
   position: centipawns and win/draw/loss for the side to move, expected score, best move, line.

   ```bash
   target/release/chess-tool evaluate --nodes 100000 --book heldout
   target/release/chess-tool evaluate --nodes 20000 --fen "6k1/5ppp/8/8/8/8/5PPP/R5K1 w - - 0 1"
   ```

`chess-tool match --a SPEC --b SPEC [--book B] [--pairs N] [--verbose]` plays two bots over opening
pairs without AlphaArena (`greedy[:PCT]`, `random`, `stockfish:NODES[:PCT]`); it produced the table
in section 4. `evaluate` and `match` take `--stockfish PATH` and `--hash-mb N`.

## 7. Verification

Run on Linux x86-64, Stockfish 17.1:

| Command | Result |
|---|---|
| `cargo test -p aa-chess` | 29 tests pass: move counts for the six standard perft positions (to depth 4 or 5), FEN and SAN, the books, frames against the rules, every ending, snapshots, bots, a game over the pipe server, Stockfish repeatability and analysis |
| `./alphaarena check configs/chess.toml --games 24 --json -` | `ok`; 6403 frames valid with binary and JSON parity; 24 games replayed identically; 24 snapshot tests; invalid action contained; 72 bot games finished |
| `./alphaarena check-determinism configs/chess.toml --games 4 --snapshot-tests 4 --json -` | `ok` |
| `./alphaarena bench configs/chess.toml --envs 16 --seconds 3 --json -` | about 287,000 env-steps/s on one core (3.5 µs per step) |
| `python3 -m unittest tests/test_chess.py` | 5 tests pass: schema, check, opening pairs, a one-update training run, direct and `rollout:` evaluation of its checkpoint, Stockfish reference and `acpl` |

The crate replaced a Python adapter built on python-chess (game version 1.0). Before that adapter was
removed, both were driven with the same calls over the pipe protocol: 550 games and 101,955 positions
from all three books, covering every ending, gave byte-identical binary and JSON frames, `describe`
texts, `greedy` moves, results and outcome scalars, and 12 games with Stockfish as the reference bot
and move analysis gave identical moves and `acpl`. The frame encoding is unchanged; position keys,
and so the state keys and which moves a weakened bot plays at random, are new in game version 1.1.

## 8. Limitations

- **No trained result yet.** The integration test trains one tiny update to prove the path works.
  No checkpoint has been trained to a meaningful strength, and the model and training values in
  `configs/chess.toml` are starting points, not tuned.
- **Stockfish is a separate process.** A search costs far more than a move (about 2 ms at 100
  nodes), so games against the `stockfish` reference and games with `analysis_nodes` run at the
  engine's speed, not the simulator's. Its path and hash size come from the environment, not from
  `[simulator.options]`.
- **Stockfish versions.** Results are reproducible for one Stockfish build. Another version or
  build plays different moves at the same node budget; the table in section 4 is for 17.1 (AVX2).
- **Draw rules.** Threefold repetition and the fifty-move rule end the game without a claim, and
  `max_plies` adjudicates a draw whatever the position. Under random play 69 % of games hit the cap.
- **Books.** 24 and 18 short hand-written lines, not a balanced engine-testing book. Random plies
  add variety but can leave one side clearly better; pairing cancels the bias, not the variance.
  Held-out lines can still transpose into training positions later in a game.
- **No benchmark case.** The game is not registered in `benchmarks/` (suite, cross-game validation).
- **Not covered.** Chess960, clocks, draw offers and resignation.
