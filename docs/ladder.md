# Evaluate a checkpoint at several difficulty levels

From the repository root, run `uv run aa build` once. Choose a finished run or a fixed
`.aa` checkpoint. Each command writes a fresh directory. Add `--plan` to print the native
commands without running games or creating files.

```bash
python3 -m benchmarks.ladder deckbuilder --player runs/deckbuilder --out runs/deck-ladder
python3 -m benchmarks.ladder hextrade --player runs/hextrade --games 240 --out runs/hex-ladder
python3 -m benchmarks.ladder solitaire --player runs/solitaire --sample --out runs/sol-ladder
python3 -m benchmarks.ladder chess --player runs/chess --level greedy --level sf100-r75 --out runs/chess-ladder
python3 -m benchmarks.ladder catanatron --player runs/catanatron --level value --out runs/catan-ladder
```

Use `--player random` to check an installation without training. Set `--baseline` to another
checkpoint or `random` to replace the default reference comparison. With `--sample` only the
candidate samples moves. To measure sampling against greedy play, use the same checkpoint for
both players and add `--sample`.

## Choose levels

Omit `--level` for all default levels. Repeat it for a subset. Levels describe the opponent or
game settings, and their order does not imply a ranking.

| Game | Levels | Interpretation |
|---|---|---|
| Relay Skirmish | `greedy`, `reply`, `tactical` | One, two or three plies of search on paired layouts |
| Pushbox | `d1`, `d3`, `d6`, `d9`, `d12` | Exact minimum moves, six extra moves allowed |
| Deckbuilder | `a0` through `a5` | Ascension, increasing difficulty |
| Solitaire | `draw1`, `draw3` | One or three cards per draw |
| Hextrade | `3p`, `4p` | One measured player facing two or three reference bots |
| Chess | `greedy`, `sf100-r90`, `sf100-r75`, `sf100-r50`, `sf100-r25`, `sf100-r0`, `sf1000-r0` | Built-in bot or [Stockfish](chess.md) with specified node count and percentage of random moves |
| Catanatron | `random`, `weighted`, `victory_point`, `value` | Four seats using the optional [Catanatron adapter](catanatron.md). Request the slow `alphabeta` level explicitly. |

The baseline takes the candidate's seat in a separate game on the same seed. Other seats
always play the level's reference bot. For example, at `sf100-r75` the default baseline
plays a match between two 100-node engines each playing 75% random moves. Neither arbitrary
bot difficulty nor the upstream Catanatron bots' information access has been calibrated here.

## Read the results

`--games` defaults to 120 validation seeds per player per level. Use full seat rotations, so
both Hextrade levels together require a multiple of 12. The driver stays within each config's
validation split and refuses missing games, errors, incorrect seat rotations, changed model
versions and mismatched pairs. It uses the shipped game config. Check assistance warnings if
training used different features.

- `report.md` shows mean score, candidate minus baseline, and approximate paired Student-t
  intervals by level and seat. Single-player scores are win rates. Chess draws count half.
- `report.json` includes the commands, checkpoint versions, candidate decision latency,
  sample counts and per-seat statistics.
- Each level retains both native eval JSON files with per-game scores and metadata.

Chess and Relay Skirmish totals average the two seats of each opening before estimating uncertainty. A single
sample or constant paired differences give no interval. These intervals measure variation
across seeds for a fixed checkpoint. They exclude training variation and have no correction
for testing multiple levels. Use independent training runs before drawing conclusions.

## Learning curves

```bash
python3 -m benchmarks.ladder deckbuilder --player runs/deckbuilder --curve --points 6 \
    --level a0 --level a5 --games 120 --out runs/deck-curves
```

`--curve` reads the numbered `checkpoints/v*.aa` files in update order. It skips aliases,
pool opponents and best-model copies. By default it evaluates every archived checkpoint.
`--points N` limits the count to N evenly spaced archive entries, retaining the first and
last. Selection is independent of scores. Use `--plan` to review the workload.

Every point faces the same validation seeds and seat schedule. The baseline runs once per
level. The horizontal axes of `curve.svg` are cumulative training seconds and environment
steps stored in the model, including training before a resume. They exclude this offline
evaluation. `report.json` stores every point with its paired and per-seat statistics in
`curve`. The top-level `levels` and the detailed Markdown seat table refer to the last
point. A peak chosen on this curve is a validation result and still needs independent
final scoring.

## Compare training recipes across seeds

Use `--offset 128 --games 128` to skip an earlier validation panel. For each of at least
two training seeds, generate a separate final ladder for each recipe. Use a completed
run directory for each player and the same levels, validation seeds and action mode.
Run the comparison from the same repository root with the original run files available.

```bash
python3 -m benchmarks.ladder.replicas \
  --pair runs/a1/ladder runs/b1/ladder \
  --pair runs/a2/ladder runs/b2/ladder \
  --pair runs/a3/ladder runs/b3/ladder --out runs/recipe-comparison
```

Each pair supplies the control first and the candidate second. The tool reads
per-game scores, checks the training seed and validation conditions, and measures
candidate minus control at each level. The [intervals](validation.md) account for
training seeds and shared evaluation games, adjusting for the number of levels.
A step mismatch above 10% in any pair prevents a verdict. Time and model capacity
can still differ. Verify the intended training changes in each run's `run.json`.
