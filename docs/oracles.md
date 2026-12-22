# Oracle evaluation

Win rate against a fixed opponent says how well a player does against that opponent. It does not say
how close the player is to correct play. For games that are solved, an **oracle** knows the true
result of every position and every move, so a player's single decisions can be graded exactly:
did the move keep the result, did it miss a win in one, does the value estimate match the truth.

This document describes the harness for that (`benchmarks/oracles/`), the two solved games it ships
with (`games/connect_four/`, `games/tic_tac_toe/`), and how to add another game, solver or expert.
Nothing here trains: it is offline evaluation, and it never looks inside a player.

## Quick start

For a run directory or a checkpoint in its `checkpoints/`, `pool/` or `best/` directory, the
harness reads the model shape and disabled hints from `run.json`. This also works for checkpoints
kept by the [transfer suite](transfer.md) with `--keep-runs`. For standalone checkpoint files,
pass any required settings after `--`, for example `-- --set model.d_model=32`. The move and
value probes use the same model settings.

```bash
uv run aa build                                         # ./alphaarena, as usual
python3 -m benchmarks.oracles build                # the two games: simulator, server, oracle

# Any AlphaArena player on held-out positions: random, reference, a checkpoint or run directory,
# or a planner such as rollout:CHECKPOINT.
python3 -m benchmarks.oracles run connect_four --player runs/my-run --split validation
python3 -m benchmarks.oracles run tic_tac_toe  --player reference   --split test --json out/ref.json

# Decisions made by anything else (another framework, a human, an LLM): a JSON-lines log.
python3 -m benchmarks.oracles positions connect_four --split test --count 200 > positions.jsonl
python3 -m benchmarks.oracles grade connect_four --decisions moves.jsonl --split test

bash benchmarks/oracles/test.sh                    # every test of the games and the harness
```

A report looks like this (the tic-tac-toe run directory was trained for two minutes):

```text
tic_tac_toe: runs/ttt on 500 positions (334 distinct, split test, exact oracle)
  outcome-preserving moves      69.0% (345/500, 95% CI 64.8-72.9)
    where a move can go wrong   56.9% (205/360, 95% CI 51.8-62.0)
  mean value loss               0.1990
  blunders                      {'draw_to_loss': 80, 'win_to_draw': 31, 'win_to_loss': 44}
  tactical errors               49.3% (179/363, 95% CI 44.2-54.4)
    missed win in one           33.3% (51/153, 95% CI 26.4-41.1)
    allowed loss in one         47.8% (139/291, 95% CI 42.1-53.5)
  value estimates (500, from alphaarena report on seeds 0..)  MAE 0.338, Brier 0.152, bias -0.102, correlation 0.325
    outcome called correctly    34.0% (170/500, 95% CI 30.0-38.3)
```

`--json FILE` writes the same numbers as JSON (`--json -` prints only the JSON); `--records` adds one
entry per graded decision.

## Entry points

| What | Where |
|---|---|
| Command line | `python3 -m benchmarks.oracles {build,positions,run,grade}` (`benchmarks/oracles/__main__.py`) |
| Python API | `benchmarks.oracles`: `load_case`, `run_alphaarena`, `run_policy`, `grade_decisions`, `grade`, `summarize` |
| Interface types | `benchmarks/oracles/interface.py`: `Position`, `Verdict`, `Decision`, `Oracle`, `Policy` |
| Metrics | `benchmarks/oracles/metrics.py` |
| Cases | `benchmarks/oracles/cases/{connect_four,tic_tac_toe}.toml` |
| Game configs | `configs/connect_four.toml`, `configs/tic_tac_toe.toml` |
| Games | `games/connect_four/`, `games/tic_tac_toe/` (each: README, simulator library, `*-server`, `*-oracle`) |
| Tests | `bash benchmarks/oracles/test.sh`; or `python3 -m unittest benchmarks.oracles.tests.test_oracles` and `cargo test --release --locked --manifest-path games/<game>/Cargo.toml` |

## Concepts

**Position and key.** A position is one decision point, named by a game-specific string, its `key`:
the moves played for Connect Four (`4453`, columns 1 to 7), the nine cells for tic-tac-toe
(`x.o.x....`, row by row, x moves first). Actions are labels too (a column `"4"`, a cell `"8"`),
listed in `legal` in the order of the simulator's action list.

**Values.** Every value is the score of the side to move: 1 a win, 0.5 a draw, 0 a loss, as in
AlphaArena's outcome scores. A move's value is the value of the position it leads to, seen from the
mover.

**Oracle and expert.** An oracle answers, for a position, its value and the value of every legal
move, plus two tactical facts: which moves win at once, and which moves let the opponent win at
once. A *solver* gives game-theoretic values and says `exact = true`. An *expert* is a strong but
fallible judge (a deep search, a tablebase with gaps, a stronger model) and says `exact = false`; the
same metrics are then agreement with the expert, and the report says so. Both shipped oracles are
exact.

**Splits and held-out positions.** Each game splits its positions three ways by a fixed hash of the
position: 60% train, 20% validation, 20% test. Symmetric twins (mirror images in Connect Four,
rotations and reflections in tic-tac-toe) hash alike, so a held-out position has no twin elsewhere.
What the split promises:

- games started from a seeded opening (`opening_plies`) only ever start in a train position;
- validation positions are for choosing checkpoints and settings; test positions are for the final
  number and nothing else;
- oracle labels of validation and test positions must not be trained on (`positions --labels`
  exists for inspection and for external evaluators).

What it does not promise: self-play is free to walk through held-out positions. The split controls
starting points and labels, not what a game may visit. In tic-tac-toe the whole game is small enough
that a trained player will have seen most test positions in play; in Connect Four (about 4.5 trillion
positions) it will have seen almost none.

**Probe games.** To ask an AlphaArena player about a position, the simulator plays a *probe game*:
reset with setting `probe = validation` (or `test`, `train`), it starts in a seeded position of that
split, and the game ends after one move. The frame is exactly a normal frame, so the player cannot
tell a probe from a game. The moved seat scores 1 if the move kept the result, and the outcome
scalars `probe_*` carry the move and its grade (`games/*/README.md`). This is how checkpoints are
evaluated without any change to AlphaArena: it is an ordinary `alphaarena eval` with one setting.
Only the real game ends after the probed move. The worlds a planner searches (`sample_hidden`) are
the same position played on as an ordinary game, so a planner's look-ahead cannot read the grade.

```bash
./alphaarena eval configs/connect_four.toml --player runs/my-run --settings probe=validation --seeds 500
# mean score = outcome-preserving move accuracy; the scalars hold the tactical flags
```

The probed seat is `seed % 2`, the seat `eval` gives the evaluated player by default. Do not pass
`--seat` with probes (the harness refuses it).

**Seeds.** Probes of the test split use the reserved test seeds of the game config
(`--seeds test`, from `seeds.test_start`); validation and train probes use the held-out evaluation
seeds (from `seeds.eval_start`). The position is a function of the seed, the split and the ply range,
so two runs with the same arguments grade the same positions.

## Metrics

All rates come with a 95% Wilson interval.

| Metric | Definition |
|---|---|
| **Outcome-preserving move accuracy** | Share of decisions whose move has the position's value: a won position stays won, a drawn one is not lost. In a lost position every move counts as preserving. |
| ... where a move can go wrong | The same, over *decisive* positions only: those where at least one legal move gives the result away. This is the number to compare players on; the plain accuracy is diluted by positions where nothing can go wrong (about half of the Connect Four probes). |
| Mean value loss | Mean of position value minus move value: 0.5 for win to draw or draw to loss, 1 for win to loss. |
| Blunders | Counts by transition: `win_to_draw`, `win_to_loss`, `draw_to_loss`. |
| Accuracy by position outcome | Outcome-preserving accuracy separately for won, drawn and lost positions (JSON only). |
| **Tactical error rate** | Over *tactical* positions (a win in one exists, or a loss in one is avoidable): share of decisions that missed the win or allowed the loss. |
| Missed win in one | Over positions with an immediate win: the move was not an immediate win. |
| Allowed loss in one | Over positions where some moves let the opponent win at once and others do not: the move was one that does. Counted whatever the position's value, so it can happen in a lost position (where it costs speed, not result) and is then still outcome-preserving. |
| **Value quality** | Over decisions that came with a value estimate `v` in [0, 1] (expected score of the side to move), against the true value `t`: `mae` mean of abs(v - t); `brier` mean squared error; `bias` mean of v - t; `outcome_accuracy` share where `v` falls in the true result's third (below 1/3 loss, above 2/3 win, else draw); `correlation` (Pearson); `mean_estimate_by_outcome`. |

A tactical error is a statement about one move ahead and needs no solver; outcome preservation needs
the full solution. A player can have perfect tactics and poor outcome preservation: Connect Four's
reference bot does (table below).

## Routes

Three ways to get decisions; all end in the same grading and report.

1. **AlphaArena players** (`run CASE --player NAME`, `run_alphaarena`). Runs `alphaarena eval` on
   probe games, reads the move of each from the outcome scalars, grades it against the oracle, and
   checks that the simulator's own grade agrees. Options after `--` go to `alphaarena eval`
   (`-- --device cpu --sample --temperature 0.5`).
   For a plain checkpoint the harness also runs `alphaarena report` on probe games, whose decision
   trace holds the value head's estimate, and grades it. `report` plays only the held-out evaluation
   seeds, so for the test split the estimates are for test-split positions of those seeds, not of the
   reserved test seeds (the report states the seeds). `--no-values` skips this, and so does `--no-ema`
   (the trace is made with the EMA weights).
2. **Python policies** (`run CASE --player py:random | py:first | py:oracle | py:oracle-noise-RATE`,
   `run_policy`). Baselines and test doubles; `py:oracle` is the ceiling of every metric.
   Anything with `name` and `decide(position) -> Decision` works through the API.
3. **Decision logs** (`grade CASE --decisions FILE`, `grade_decisions`). For players outside
   AlphaArena. One JSON object per line:

   ```json
   {"key": "4453", "action": "4", "value": 0.62}
   {"key": "445", "action_index": 0}
   ```

   `action` is a label, `action_index` an index into the position's legal moves; give one. `value`
   is optional (`--value-range signed` accepts [-1, 1]). `--split test` counts only test positions
   and reports how many others were dropped. `positions CASE --split S --count N` prints positions
   to decide on.

## Adding a game, a solver or an expert

The harness needs an object with two methods (`interface.Oracle`):

```python
class MyOracle:
    game = "my_game"
    exact = True          # False for an expert
    def solve(self, keys): ...                      # -> [Labelled(Position, Verdict)], ValueError for a bad key
    def held_out(self, split, start, count): ...    # -> the probe positions of seeds start..start+count-1
```

The simplest way to provide one is a program, wrapped by `CommandOracle`:

- `PROGRAM solve` reads keys on stdin, one per line, and prints one record per line;
- `PROGRAM positions --split S --seeds START:COUNT [--min-plies N --max-plies N]` prints the records
  of the probe positions.

A record:

```json
{"game": "connect_four", "key": "17273", "ply": 5, "to_move": "o", "terminal": false,
 "split": "train", "legal": ["1","2","3","4","5","6","7"],
 "exact": true, "value": 0.5,
 "action_values": {"1": 0.0, "2": 0.0, "3": 0.0, "4": 0.5, "5": 0.0, "6": 0.0, "7": 0.0},
 "wins": [], "allows_win": ["1","2","3","5","6","7"]}
```

`value` must equal the best `action_values` entry; `exact` defaults to false. An established external
solver can be used the same way, behind a small wrapper that prints this format.

To evaluate AlphaArena players on the game, its simulator must offer probe games: a `probe` setting
(`off`, `train`, `validation`, `test`) and the `probe_*` outcome scalars, as the two games here do,
with the probe position a function of the seed that `positions` reproduces. Then add
`benchmarks/oracles/cases/<game>.toml` (config, oracle command, ply range). Without probe games the
decision-log route still works for any player that can be asked for a move outside AlphaArena.

## Baselines

Test split, 1000 probe positions each (`run CASE --player P --split test --count 1000`).

| Game | Player | Outcome-preserving | ... where a move can go wrong | Mean value loss | Tactical errors | Missed win in one | Allowed loss in one |
|---|---|---|---|---|---|---|---|
| Connect Four | `random` | 68.8% (688/1000) | 39.4% (203/515) | 0.274 | 66.9% (320/478) | 83.5% (132/158) | 58.0% (224/386) |
| Connect Four | `reference` | 91.5% (915/1000) | 83.5% (430/515) | 0.068 | 0.0% (0/478) | 0.0% (0/158) | 0.0% (0/386) |
| Tic-tac-toe | `random` | 50.2% (502/1000) | 30.6% (220/718) | 0.340 | 72.1% (509/706) | 65.4% (189/289) | 71.6% (417/582) |
| Tic-tac-toe | `reference` | 100.0% (1000/1000) | 100.0% (718/718) | 0.000 | 0.0% (0/706) | 0.0% (0/289) | 0.0% (0/582) |
| either | `py:oracle` | 100% | 100% | 0 | 0% | 0% | 0% |

The 1000 Connect Four probes are 980 distinct positions, the 1000 tic-tac-toe probes 509.

Reading: random play keeps the result in two thirds of Connect Four positions only because half of
them cannot be spoiled. Connect Four's reference bot never makes a one-move mistake and still gives
the result away in one of six positions where that is possible: the gap between tactics and exact
play is what the oracle measures. Tic-tac-toe's reference bot is itself perfect.

## How the oracles were checked

- **Tic-tac-toe.** The Rust table is compared with a second minimax on all 5478 legal positions, and
  with the separately written Python solver (`TicTacToeOracle`) on all 4520 unfinished positions,
  record for record, split included.
- **Connect Four.** The solver agrees with plain minimax on 300 random late positions; with
  all of 3000 positions sampled from John Tromp's 8-ply database (the UCI "Connect-4" data set, an
  independent exact solution; a one-off check, the data is not in the repository); and it solves the empty board as known (first player wins in column 4 only; columns 3 and 5 draw; the
  rest lose).
- **Plumbing.** Every `run` re-grades the simulator's moves with the oracle command and fails if the
  simulator's scalars disagree, so a wrong seed-to-position or action mapping cannot pass silently.
  `alphaarena check` passes for both games over the C interface and over the pipe server.

## Limitations

- **Value estimates of AlphaArena players** are only available for plain checkpoints (through
  `alphaarena report`), on evaluation seeds, with the EMA weights. Planners and `--no-ema` runs get
  move metrics only. The estimate graded is the value head's
  output mapped to a score with `[reward]`; a config whose reward is not the game score would need
  its own mapping.
- **Win, draw, loss only.** The oracles grade the result, not the distance to it: a move that wins
  in 15 instead of 3 is outcome-preserving. The Connect Four solver can give exact scores
  (`solver::score`) but the metrics do not use them.
- **Connect Four openings are expensive.** There is no opening book. Positions with fewer than 8
  stones take seconds to minutes each, so the case probes 8 to 36 stones (tens of milliseconds a
  position on average) and says nothing about the first moves. The empty board takes about five
  minutes.
- **Probe positions are not a model's own games.** They come from a mix of random and one-move
  tactical play. They cover positions a strong player would rarely reach, and under-sample the quiet
  positional play of strong games. Grading a player's own games is possible through the decision-log
  route.
- **Tic-tac-toe is tiny.** The test split has about 900 positions (120 up to symmetry); a few
  hundred probes repeat positions, and a self-play-trained model has usually visited them. Use it as
  a correctness check and a fast smoke test, and Connect Four for generalization.
- **Held-out means held out as starts and labels**, not unvisited (see Splits above).
- **Reference bots.** Connect Four's reference bot is a one-move tactical player, not an expert; no
  exact Connect Four opponent is offered for full games, because early positions are too slow to
  solve at play time.
- **Standalone packages.** The two games are excluded from the root Cargo workspace: `uv run aa test` and
  `cargo test --workspace` do not run their tests, and the oracle cases are not registered in
  `benchmarks/suite.toml`. `bash benchmarks/oracles/test.sh` runs everything.
