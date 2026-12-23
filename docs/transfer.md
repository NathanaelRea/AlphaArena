# Cross-game transfer experiments

`benchmarks/transfer/` answers one question: does a training recipe chosen on some games still work
on games it was not chosen on? It picks a recipe on the development games, freezes it, runs it
unchanged on the held-out and additional games, and reports strength, learning speed, generalization
and reliability per game. A second command compares two such reports game by game for regressions.

It builds on the benchmark library (`benchmarks/lib.py`) and drives the same `./alphaarena`
commands as the other harnesses. Python 3.11+, standard library only.

| Split | Games | Role |
|---|---|---|
| development | `tic_tac_toe`, `connect_four`, `kuhn_poker`, `solitaire`, `hextrade` | The recipe is selected here. |
| held-out | `checkers`, `othello`, `leduc_poker`, `deckbuilder`, `catanatron` | Never seen before the freeze. |
| additional | `chess`, `blackjack`, [recall, delay and chain](diagnostics.md), [Pushbox](pushbox.md), [Relay Skirmish](skirmish.md) | Run with the frozen recipe, reported separately. |

Each game is `configs/<id>.toml`. Everything about the experiment is in
`benchmarks/transfer/manifest.toml`.

## Commands

Run from the repository root after `uv run aa build`. Build the two standalone games with
`python3 -m benchmarks.oracles build`. See [OpenSpiel](openspiel.md), [chess](chess.md) and
[Catanatron](catanatron.md) for optional dependencies.

```bash
# Which games and tracks can run on this machine, and why the others cannot
python3 benchmarks/transfer/cli.py status

# Exercise installed games and retain their checkpoints. Use a fresh directory for each run.
python3 benchmarks/transfer/cli.py run --profile integration --keep-runs --require-all \
    --out-dir runs/transfer/check-01

# Preview command templates without launching simulators
python3 benchmarks/transfer/cli.py plan --profile quick

# The whole experiment writes development.json, recipe.lock.json,
# transfer.json and transfer.md into the output directory.
python3 benchmarks/transfer/cli.py run --profile quick --out-dir runs/transfer/quick

# The same in three steps
python3 benchmarks/transfer/cli.py dev      --profile full --out-dir runs/transfer/full
python3 benchmarks/transfer/cli.py freeze   --profile full --out-dir runs/transfer/full
python3 benchmarks/transfer/cli.py transfer --profile full --out-dir runs/transfer/full

# Regression check of a candidate report against a baseline report
python3 benchmarks/transfer/cli.py compare runs/transfer/main/transfer.json \
    runs/transfer/branch/transfer.json --fail-on-regression

# Tests
python3 -m unittest discover -s benchmarks/transfer/tests -v
```

Useful options: `--games a,b` and `--recipes a,b` narrow a run, `--splits` and `--tracks` narrow
`transfer`, `--keep-runs` keeps checkpoints in separate `OUT_DIR/work/development-*` and
`OUT_DIR/work/transfer-*` directories for each invocation, `--require-all` makes `transfer`
and `run` exit 1 when a non-optional game is unavailable or fails, and `status --strict` does the
same for the probe alone. `report SUMMARY.json` renders the Markdown again.

Exit codes: `0` success, `1` a regression or a missing required game when asked to fail on it,
`2` a protocol error (no frozen recipe, a manifest edited after the freeze, reports that cannot be
compared).

## Timed strength runs

Choose `5m`, `1h`, `8h` or `24h` to give **each training replica** that duration.
All four use three independent training seeds, the configured network, 480 validation games
and 120 games per search evaluation. The following focused comparison costs about 45 minutes
of training plus evaluation. One development recipe on one game takes 15 minutes, then
two games with new seeds take another 30. Sampled play reuses the same checkpoint.

```bash
python3 benchmarks/transfer/cli.py run --profile 5m --recover --require-all \
  --games tic_tac_toe,diagnostic_recall --recipes ppo_default \
  --tracks zero_knowledge,sampled --out-dir runs/transfer/first-timed
```

With all games installed, both recipes and both trained tracks, the full 1h profile
allocates 132 hours of training before evaluation. Use `plan` to inspect the commands.
The trainer stops at update boundaries. Timed profiles use `env_steps = 0` and a fixed
`teacher_labels` count. Demonstration collection and cloning consume the teacher's
time budget. A timed match requires positive work, a time-limit stop and a recorded
training duration within 0.1 seconds below to 5% above target. Step counts can differ.
The JSON records process wall time separately. Timed runs keep the final checkpoint
and omit periodic archives to limit disk usage.

Repeat the command with `--recover` after an interruption. From the first launch this
stores completed, error-free training replicas in `completed/` and retains checkpoints
in `work/`. The development and transfer stages have separate records. A frozen run
goes directly to transfer. Interrupted replicas restart from scratch. Baselines, sampling
and planning run again. Recovery checks the frozen contract, revision, simulator schema,
harness, launcher, local native binaries and checkpoint. Use a new directory when changing
external programs or dependencies, which are outside these checks. Run one writer per directory.

Read **Performance against the reference** in `transfer.md`. A positive difference
means higher mean performance on the same validation seeds. Its interval covers variation
across training replicas conditional on these seeds. The JSON also retains per-replica
paired comparisons. Time to reference measures the first confirmed crossing of the reference
mean, separately from the easier normalized threshold. Crossings use background evaluations
and can be noisy. Both shared-checkpoint tracks report inference costs separately.

## Protocol

### 1. Development (`dev`)

Every recipe in `[recipes.*]` trains on every available development game, on the selection track
only (zero-knowledge), with `replicas` independent training seeds starting at
`seeds.selection_base`. `dev` refuses any game that is not a development game.

A recipe is a list of `--set` overrides for training. The manifest is rejected if a recipe touches
seeds, simulator settings, rewards, hints, history, teachers, distillation, planning, evaluation or
the budget: those would change what is measured rather than how the agent trains.

### 2. Freeze (`freeze`)

The first recipe is the baseline. It is replaced only by a candidate that improves the mean
normalized result by `selection.min_gain` and loses no more than `selection.max_game_regression`
on any development game. A candidate needs complete, error-free replicas, matched budgets,
no unexpected assistance and a reliable reference gap on each selected game. This avoids
averaging raw chip returns with win rates.

The result is `recipe.lock.json`: the recipe, the selection evidence, and `contract_sha256`, a hash
over the recipe, the profile's budget, the track definitions, every game entry (split, config,
metric, budget scale), each config file's contents, the seeds and the scoring rules. `description` and `hint` strings and the
`[regression]` tolerances are not part of the hash.

Safeguards:

- `freeze` accepts only a development summary of the same profile that contains no held-out or
  additional game.
- `transfer` refuses to run without a lock, with a lock of another profile, or when the manifest no
  longer hashes to `contract_sha256`.
- Every `transfer` run that includes a held-out or additional game is appended to the lock's
  `exposures` before the first game starts. `freeze` then refuses to overwrite that lock, and `run`
  refuses before it trains anything. With
  `--force-refreeze` it does, and the new lock carries the count as `prior_exposures`, which every
  later report prints as a warning.

### 3. Transfer (`transfer`)

The frozen recipe runs on all three splits and all four tracks, with training seeds starting at
`seeds.transfer_base`. The development games are trained again with these fresh seeds, so the
development numbers next to the held-out ones are not the ones the recipe was selected on.

## Tracks and matched budgets

| Track | What the agent gets | Needs |
|---|---|---|
| `zero_knowledge` | PPO from scratch with the simulator's unassisted policy inputs. | — |
| `sampled` | The same zero-knowledge checkpoint with temperature-one sampling instead of greedy play. | — |
| `teacher` | Reference-bot demonstrations, behaviour cloning, then PPO with an imitation term (`teacher-collect`, `clone`, `train --resume`). | `reference_bot` |
| `search` | The zero-knowledge checkpoint of the same replica, played through the sampled-world planner (`--player rollout:CHECKPOINT`). | `sample_hidden`, `snapshot_restore` |

For step-based profiles, every trained arm gets `env_steps` environment steps (`train.total_env_steps`) and
`time_limit_minutes` of wall time, each multiplied by the game's `budget_scale`, at the same model
size. In the teacher track the steps of the teacher-labelled games (`teacher_fraction` of the
budget) are charged first and PPO gets the remainder, and the time spent collecting and cloning is
deducted from the time available for PPO.

Both training tracks use an 80/20 mix of current and prior policies in multiplayer games.
Reference bots can evaluate a model or label teacher data. They occupy no seats in PPO training.
The harness turns off privileged critic inputs and all simulator fields marked with a hint group
for both training and inference. It uses the declared metric alone as the reward. Poker and
blackjack encode the terminal `return` scalar at unit weight through the native reward shaping
interface, so the config records a shaping term for those games. The protocol relies on adapter
authors correctly marking derived hints and private fields.

In step-based profiles training stops after the first complete update that reaches the step target, so arms overshoot by
up to one update. `budget_check` in each game's record lists what every arm was charged and marks
the game `matched: false` when an arm fell short, was stopped by the time limit, overshot by more
than two of its own mean updates, or when the largest charge exceeds the smallest by more than
`budget.max_ratio` (1.25). The last case appears when a single update is a large part of the
budget, as in the `quick` profile on games with long episodes. Unmatched games get a warning, and
losing the match is a regression in `compare`.

The search track trains nothing. Its training budget is the zero-knowledge arm's by construction;
its extra cost is inference time, reported as `seconds_per_game`.

Lookahead hints are switched off in every training and evaluation command
(`hints.lookahead.enabled=false`), so no track sees exact future states. Each trained arm records
what its run was given, read from the config the run saved in `run.json`: teacher data, a
pretrained start, lookahead, reward shaping, history. A zero-knowledge arm that reports a teacher,
a pretrained start, lookahead or search is listed under `violations` and warned about.

The Catanatron bots are given the full game state by their upstream library, so that game's
reference scores and teacher labels carry a standing warning in every report.

## What is measured

All evaluations use validation seeds (`--seeds N`, the first `N` of each config's `[seeds]`). The
reserved test seeds are never touched.

**Metric.** A game is scored on `score` (win rate, or the seat's share in a multiplayer game)
unless its manifest entry names an outcome scalar. The two poker games and blackjack use `return`
(chips), because their configs reward chips and a win count would measure a different game.

**Opponents.** Single-player games have none. Otherwise an arm is evaluated against the reference
bot (when the simulator has one) and against random play; the first of these is the primary
opponent and gives the arm's score. `eval_games` is a multiple of 12 so two-, three- and
four-seat rotations are balanced.

**Per-game strength.** For each track: the mean over replicas, sample standard deviation, range and
a 95% Student-t interval over replicas (`score`), plus the same per opponent (`by_opponent`).
The replica is the unit: with two replicas the interval is very wide, and with one it is absent.

**Normalized reference score.** `(score - random) / (reference - random)`, with both anchors
measured on the same seeds against the same opponent. It is withheld, with a status saying why, in
these cases:

| Status | Meaning |
|---|---|
| `no_reference_bot` | The simulator has no reference bot. |
| `reference_baseline_failed` | It has one, but evaluating it failed (for example chess without Stockfish). |
| `reference_not_above_random` | The reference scored no better than random. |
| `reference_gap_too_small` | The gap is below `normalization.min_gap`. |

The search track recomputes both baselines on the planner's subset of seeds. All tracks use
Wilson intervals for binary game scores and Student-t intervals for fractional scores and
outcome scalars. When random and reference intervals overlap, the report shows the individual
normalized value with a warning. Split averages require separated intervals, matched budgets,
complete replicas and no game errors or unexpected assistance. They clip normalized values to
`normalization.clip`.

**Steps and time to threshold.** Training runs the background evaluator every `curve_every`
updates on `curve_games` validation games, which gives a learning curve of score against
environment steps and training seconds. The threshold is
`random + threshold.normalized * (reference - random)`, or `random + threshold.fallback_gain` when
there is no usable reference. A replica reaches it at the first curve point from which `confirm`
consecutive points are at or above it. The arm's final evaluation is appended as the last curve
point when the evaluator did not reach the last version. A replica that never reaches the threshold
is recorded as censored at its last point, not dropped. A curve with fewer than three points gets a
warning. Across replicas the report gives how many reached it and the median steps
and seconds, counting an unreached replica as later than any reached one, so the median exists only
when more than half the replicas got there. Teacher arms start their curve at the cost of the
teacher data.

**Track comparisons.** Teacher and search are each compared with zero-knowledge on the same
validation seeds, replica by replica; the report gives the mean difference with a t interval over
replicas.

**Generalization.** For each track and split: the mean, median and minimum clipped normalized
score, how many games were scored, and every game left out with its reason. The gap is the split's
mean minus the development mean. The JSON includes the gap with and without games that needed
clipping. The report withholds the gap if dropping those games reverses its sign or empties
either split. A side with fewer than three scored games gets a warning.

**Reliability.** For each game and track: replicas completed out of attempted and why the others
failed, evaluation and training game errors, the worst replica, the span between replicas, and how
many replicas' own intervals lie above the random baseline.

Averages across games describe a split. They are never used to decide a regression.

## Unavailable games and tracks

`status`, `dev` and `transfer` probe each game with `alphaarena schema`. A game that cannot run is
skipped, printed to stderr, listed under `unavailable` in the JSON and under "Games that did not
run" in the Markdown, with one of these reasons:

| Reason | Meaning |
|---|---|
| `config_missing` | `configs/<id>.toml` does not exist. |
| `config_invalid` | The config is not valid TOML. |
| `simulator_library_missing` | A `capi` game whose shared library is not built. |
| `simulator_command_missing` | A `pipe` game whose adapter program is not there. |
| `schema_probe_failed` | The simulator did not start; the detail is its last error line (a missing Python package shows up here). |

Games marked `optional = true` in the manifest need something outside `uv run aa build`: the
OpenSpiel adapter (`kuhn_poker`, `leduc_poker`, `checkers`, `othello`, `blackjack`), Catanatron, and
Stockfish for chess's reference bot. Their `hint` says how to install it. Optional or not, a missing game is always
reported; `--require-all` fails the run only for the non-optional ones.

A track a simulator cannot support is recorded as `unavailable` with the missing capabilities. A
game or arm that fails while running (a crash, a timeout, a reference bot that cannot start) is
recorded as `failed` with the command's last error line, and the run continues.

## Regression check (`compare`)

`compare BASELINE CANDIDATE` reads two `transfer.json` files of the same profile.

| Finding | Level |
|---|---|
| A game or track that ran in the baseline does not run in the candidate | regression |
| Score drop beyond `regression.score_tolerance` and the Welch 95% margin across replicas | regression |
| Score change beyond tolerance with fewer than two replicas or zero variance on either side | warning |
| Random or reference score moves beyond tolerance | warning |
| Score drop beyond the tolerance but inside that noise | warning |
| Fewer replicas completed, or more game errors | regression |
| A zero-knowledge arm newly reports assistance | regression |
| Budgets were matched and no longer are | regression |
| Most replicas no longer reach the threshold | regression |
| Median steps to threshold grew by `regression.steps_slowdown`, or fewer replicas reach it | warning |
| The generalization gap worsened by `regression.gap_tolerance` | warning |

Different profiles, frozen contracts, shared game schemas or primary opponents make reports incomparable (exit 2).
`--fail-on-regression` exits 1 on any regression, and `--strict` makes warnings fail too.

## Exploring candidate recipes (`explore.py`)

The full profile costs hours per recipe and game. `benchmarks/transfer/explore.py` is the cheaper
loop that finds a candidate worth putting in `[recipes.*]`: it trains arms (lists of `--set`
overrides) on chosen games and seeds with the zero-knowledge track's own overrides, scores each
checkpoint once at the end on the validation seeds, and adds the exact measures the repository
has: outcome-preserving move accuracy against the solved-position oracles (`tic_tac_toe`,
`connect_four`, see [oracles](oracles.md)) and exploitability (`kuhn_poker`, `leduc_poker`; greedy
play is exact, sampled play an upper estimate). It draws no learning curves and checks no budgets.

```bash
python3 benchmarks/transfer/explore.py grid SPEC.json --out runs/explore/NAME --jobs 3
python3 benchmarks/transfer/explore.py table runs/explore/NAME     # mean ± sd over seeds per arm
python3 benchmarks/transfer/explore.py arena runs/explore/NAME     # arms play each other, same seed
```

The spec format is at the top of the script. An arm can name its own `alphaarena` build, so two
builds can be compared on equal terms; the probes run that build too (`./alphaarena` runs
`$ALPHAARENA_BIN` when it is set). Model players read their network shape from their checkpoint,
so arms with different `model.*` overrides can meet in the arena.

Use seeds outside `seeds.selection_base` and `seeds.transfer_base` for exploration, and run
held-out games only with a recipe that is already fixed. The results in
[docs/results/value-normalization.md](results/value-normalization.md) were produced this way.

## Profiles

The [strength pilot](results/strength-pilot.md) shows how to reproduce the 15-game integration
run and use the `controls` profile for the three diagnostics. The [timed profiles](#timed-strength-runs)
measure what fits within a training duration. The following profiles stop at an environment step target.

| | `integration` | `quick` | `full` |
|---|---|---|---|
| Replicas | 1 | 2 | 5 |
| Env steps per arm | 256 | 1,536 | 2,000,000 |
| Time limit per arm | 2 min | 2 min | 60 min |
| Evaluation games | 12 | 24 | 600 |
| Search games | 12 | 12 | 120 |
| Model | width 32, one layer | width 32, one layer | each config's own |

`integration` checks that the adapters, training and evaluation work together. `quick` also
checks variation across replicas and planning on fewer seeds. Both profiles are too small for
claims about playing strength or generalization. The full profile has not been run.

## Limits

- The teacher track labels one set of teacher games per game and shares it between replicas, which
  differ in their training and imitation seeds. Every replica is charged the full labelling cost.
- The matched budget is training time or environment steps with a wall-time ceiling. CPU time, memory and GPU time
  are not matched or measured.
- The learning curve comes from the background evaluator, which skips a version when the previous
  evaluation is still running and does not evaluate versions still pending when training ends. On
  slow simulators the curve can have very few points, so time to threshold has the resolution of
  the evaluations that ran.
  The evaluator shares the machine with training, and arms run one after another, so wall times
  from different machines or loads are not comparable.
- Normalized scores depend on each game's reference bot. Bots differ widely in strength, so a
  normalized score of 1 means "as good as that game's bot", not the same skill across games.
- A reference bot that needs an external program (Stockfish for chess) is only discovered when its
  baseline runs; the game is then reported with `reference_baseline_failed` and a failed teacher
  track.
- The lock covers configuration files. A simulator implementation can change without its schema
  changing. Keep the revision and benchmark outputs with each result.
- `uv run aa test` runs the transfer tests with the built-in toy game. Run the multi-game experiment separately.
