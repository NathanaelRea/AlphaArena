# League history: persistent benchmark league and training quality dashboard

`benchmarks/league_history/` keeps a benchmark league for each game across training runs and sessions.
It evaluates checkpoints on a schedule as training writes them, rates them against a frozen roster with
the native `league` command, tests each new best checkpoint against the current champion in paired
games, flags regressions, and renders one self-contained HTML dashboard.

It is a standalone Python 3.11+ standard-library tool. It plays no games itself: every result comes from
`./alphaarena eval`, `league`, `compare` and `checkpoint`, and the files those commands write are kept.
The Mojo sources, the optimizer and the benchmark suite in `benchmarks/run_benchmarks.py` are not changed
or imported.

## Quick start

Run from the repository root after `uv run aa build`.

```bash
# 1. Describe the league. `new` reads the model shape from each run's run.json.
python3 -m benchmarks.league_history new hextrade-small --config configs/hextrade.toml \
    --run runs/hextrade-3/ppo/run --run runs/hextrade-3/hybrid/run \
    --roster reference --roster random --opponent reference --opponent random \
    --out runs/league-history/hextrade-small.toml

# 2. Evaluate what is due, refit the league, test promotion, write the dashboard.
python3 -m benchmarks.league_history tick runs/league-history/hextrade-small.toml

# 3. Keep doing that while training runs (poll every 60 seconds).
python3 -m benchmarks.league_history tick runs/league-history/hextrade-small.toml --watch 60

# 4. Gate a script or CI job on the newest checkpoint of every run.
python3 -m benchmarks.league_history check runs/league-history/hextrade-small.toml
```

Open `runs/league-history/<league_id>/dashboard.html` in a browser. Shipped example manifests for Gem
market, Hextrade and Solitaire are in `benchmarks/league_history/leagues/`.

## Entry points

`python3 -m benchmarks.league_history COMMAND` or `python3 benchmarks/league_history COMMAND`. Every
command accepts `--store DIR` (default `runs/league-history`), `--root DIR` (what manifest paths are
relative to, default the repository), `--bin FILE` (default `./alphaarena`, or `$ALPHAARENA_BIN`),
`--timeout SECONDS` for one native command, `--quiet` and `--verbose` (print each native command).

| Command | Purpose |
|---|---|
| `new ID --config FILE --run DIR ... [--roster SPEC ...] [--opponent BOT ...] [--out FILE]` | Write a manifest for existing runs, with the `--set model.*` overrides their checkpoints need. |
| `init MANIFEST [--new-epoch]` | Create the store and freeze the roster. `tick` does this on first use. |
| `status MANIFEST [--json]` | Champion, evaluated checkpoints, checkpoints waiting, open regression flags. Plays no games. |
| `tick MANIFEST [--max N] [--watch SECONDS] [--no-league] [--no-promote] [--force-league] [--new-epoch] [--fail-on-regression] [--strict]` | One scheduled pass (below). With `--watch` it repeats. |
| `promote MANIFEST [--candidate RUN@vN] [--force]` | Paired test of one evaluated checkpoint against the champion. |
| `check MANIFEST [--strict]` | Exit 1 if the newest evaluated checkpoint of any run is `regressed` (`--strict`: or `suspect`). Plays no games. |
| `dashboard MANIFEST ... [--out FILE] [--png DIR]` | Rebuild `summary.json`, `summary.md` and `dashboard.html`. Several manifests give one page with a section per game. |

Exit codes: 0 success, 1 regression (`check`, `tick --fail-on-regression`), 2 a manifest, store or native
command error.

## Manifest

A TOML file defines one league for one game and one model shape.

```toml
schema_version = 1
league_id = "hextrade-small"
config = "configs/hextrade.toml"
set = ["model.d_model=32", "model.n_layers=1"]   # --set overrides for every native call
settings = []                                      # --settings KEY=VALUE for every native call

[schedule]
every_updates = 25        # evaluate checkpoints whose update is a multiple of this
include_latest = true     # and the newest checkpoint of each run, whatever its update
include_pool = true       # RUN/pool snapshots count as historical checkpoints
max_per_tick = 0          # checkpoints per pass; 0 = all that are due

[evaluation]
games = 300                             # the first N validation seeds, per checkpoint and opponent
opponents = ["reference", "random"]     # multiplayer; leave empty for a single-player game

[league]
games = 30                # per table (multiplayer) or deals per player (single-player)
bootstrap = 200
anchor = "reference"      # a roster label, "mean" or "auto"
max_players = 6           # roster included

[promotion]
opponent = "reference"    # default: the first evaluation opponent
max_games = 600           # paired seeds, taken after the scheduled ones
batch = 150               # seeds between sequential tests
delta = 0.03              # improvement in mean score the test asks for
alpha = 0.05
beta = 0.05
regression_tolerance = 0.05
block_on = "regressed"    # which regression status blocks a promotion: regressed, suspect or never

[[roster]]                # frozen reference players
label = "reference"
spec = "reference"        # a bot, a planner spec such as "mcts:reference", or one checkpoint file

[[roster]]
label = "v1-release"
spec = "runs/old/checkpoints/v000400.aa"
sha256 = "…"              # optional pin, verified when the roster is frozen

[[run]]                   # tracked training runs
label = "ppo-3"
path = "runs/hextrade-3/ppo/run"   # a run directory or a folder of vNNNNNN.aa files
steps_offset = 0          # environment steps spent before this run (pretraining, a resumed parent)
seconds_offset = 0.0
```

Checkpoints do not record their model shape, so every checkpoint in one league must load with the same
`config` and `set`. Runs with different shapes need separate leagues.

## What one pass does

`tick` holds a lock on the store, so a watcher and a manual pass cannot interleave.

1. **Epoch check.** The benchmark definition (config file contents, `set`, `settings`, evaluation games
   and opponents, league games and anchor, the roster with checksums) is fingerprinted. If it differs
   from the current epoch, the pass stops and names what changed. `--new-epoch` accepts the change: later
   results are recorded under a new epoch and the dashboard shows only the current one. The simulator's
   schema hash is checked in the same way after a rebuild.
2. **Roster baselines.** Each roster player is scored once per epoch on the scheduled seeds.
3. **Scheduled evaluation by update.** The tool lists numbered checkpoints in each run's `checkpoints/`,
   `best/` and `pool/`, plus `latest.aa` when it is newer than any numbered file (its update is read with
   `alphaarena checkpoint`). Those not yet evaluated whose update is a multiple of
   `schedule.every_updates`, and each run's newest, are due, oldest first. Each is copied into the
   store, then scored with `alphaarena eval` against every opponent on the first `evaluation.games`
   validation seeds. The record keeps the score and its interval, the win rate and its Wilson
   interval, the score in each seat, decision latency, parameter count and the training cost at that
   update.
4. **League refit.** One `alphaarena league` call over the roster, the champion, each run's newest
   checkpoint, the newest checkpoints of this pass and an even spread of the earlier history, up to
   `league.max_players`. Ratings are refitted jointly each time with the anchor at 0.
5. **Regression checks** for each new checkpoint (below).
6. **Promotion.** The new checkpoint with the best scheduled score against the promotion opponent is
   tested against the champion (below).
7. **Dashboard.** `summary.json`, `summary.md` and `dashboard.html` are rewritten.

A pass with nothing due plays no games.

## Frozen roster and historical checkpoints

Roster checkpoints are copied to `STORE/roster/<label>.aa` with their SHA-256 when the epoch begins.
From then on the copy plays: the original can be moved, retrained over or deleted. A modified or missing
copy stops the next pass. Bots and planner specs are frozen only by name, so their behaviour follows the
built binary; the schema hash check catches a changed game, but not a changed bot.

Every evaluated checkpoint is copied to `STORE/archive/<run>/vNNNNNN.aa`. Trainers prune and overwrite
their checkpoints; the archive is what the league plays, so history survives the run directory. In a new
epoch the archived checkpoints are evaluated again on schedule, with the training cost recorded earlier.
A different file appearing under an archived run label and update is refused: track restarted training
under a new `[[run]]` label.

## Uncertainty

All intervals are 95%.

| Number | Source | Interval |
|---|---|---|
| Scheduled mean score | `eval` `score`, `score_ci95` | Native interval on per-game scores |
| Scheduled win rate | `eval` `win_rate`, `ci95` | Native Wilson interval |
| Elo | `league` `elo`, `ci95`, `se` | Native bootstrap over games (`league.bootstrap` resamples) |
| Promotion | `compare` LLR and verdict; `a.csv`, `b.csv` | Sequential test, plus a Student-t interval on per-seed differences |
| Regression checks | Scheduled `eval.csv` of both checkpoints | Student-t interval on per-seed differences |

Paired differences use only seeds both sides played. In multiplayer both sides sit in the same seat
(`seed % players`) against the same opponents on each seed.

## Per-seat scores

`league_by_seat` is each player's mean score in each seat over the league tables, which play every
rotation, so seats are balanced. `evals.<opponent>.by_seat` is the scheduled score per seat. Promotion
records the paired difference per seat (`by_seat`), and regression checks include one row per seat. The
dashboard has a table of both.

## Champion promotion

The first evaluated checkpoint becomes champion (`seeded`). After that a candidate must beat the champion
in `alphaarena compare`, a sequential probability ratio test on common seeds, against
`promotion.opponent`. In a single-player game both simply play the same deals.

- The seeds are validation seeds `eval_start + evaluation.games` onward, written to a seed file. The
  candidate was chosen for its score on the scheduled seeds, so it is tested on seeds that did not
  select it. Loading the manifest fails if this range would reach the training or reserved test seeds.
  The reserved test split is never played.
- `promoted`: the test accepted an improvement of `delta` (H1) and no gate failed.
- `blocked`: H1, but the candidate is `regressed` against the champion for some opponent on the
  scheduled seeds (`block_on` sets the threshold).
- `rejected`: the test accepted no improvement (H0). `undecided`: neither bound was reached within
  `max_games`; the champion stays.
- `skipped`: the candidate is already significantly below the champion on the scheduled seeds, so no
  games are played.

A candidate is tested once against a given champion. `promote --force` repeats the test and ignores the
gates. The champion is an archived checkpoint and carries over between epochs.

## Regression checks

Each new checkpoint is compared, paired by seed on the scheduled games, with the champion and with the
previous evaluated checkpoint of its run, for every opponent and every seat.

| Status | Rule |
|---|---|
| `regressed` | The whole interval of the difference is below zero. |
| `suspect` | The mean dropped by more than `regression_tolerance`, but the interval includes zero. |
| `ok` | Neither. |
| `unknown` | Fewer than two common seeds. |

A per-seat row alone raises a checkpoint to `suspect` at most: seats split the seeds into many small
tests and some fail by chance. The dashboard also lists the native league's `forgetting` rows, which are
unpaired and should be read against the Elo intervals.

## Dashboard

`dashboard.html` is one file with inline SVG and no network requests. It follows the system light or dark
theme. For each game it shows:

- Tiles: champion, checkpoints evaluated and waiting, roster, regression flags, last league fit.
- **Strength by environment steps** and **strength by training time**: Elo with its interval per
  checkpoint, one line per run, roster players as dashed reference lines, the champion circled. Without a
  league fit the scheduled score is plotted. Without training cost the x axis is the update.
- **Scheduled score** against each opponent with its interval and the fair share.
- **Strength by inference cost**: Elo against mean decision latency.
- Leaderboard with training cost (update, environment steps, wall time) and inference cost (mean and
  p95 milliseconds per decision at batch size 1, parameters, evaluation milliseconds per game).
- Mean score by seat, the promotion log, regression checks and forgetting.

Hover a point for its numbers. `summary.json` holds everything the page shows; `summary.md` is a short
leaderboard for a pull request or a log.

`--png DIR` also writes two static charts per league with matplotlib. matplotlib is not a dependency of
AlphaArena and is imported only by `benchmarks/league_history/plots.py`:

```bash
uv run --with matplotlib python -m benchmarks.league_history dashboard MANIFEST --png runs/league-history/png
```

## Training and inference cost

Training cost is read from the run's `metrics.jsonl` record for the checkpoint's update: `env_steps`,
`elapsed_s` and `games_total`, plus the manifest's offsets. Inference cost comes from `eval`:
`latency_ms` and `p95_ms` are wall time per decision at batch size 1 on the evaluation device,
`parameters` is the weight count, and `eval_ms_per_game` is the whole evaluation divided by its games
(simulator and opponents included).

## Store layout

```
runs/league-history/<league_id>/
  history.jsonl            append-only events: epoch, roster_eval, checkpoint_eval, league, regression, promotion
  roster/<label>.aa        frozen roster checkpoints
  archive/<run>/vNNNNNN.aa evaluated checkpoints
  native/<seq>-<name>/     files the native commands wrote for that event (eval.json, eval.csv, league.json, ...)
  summary.json  summary.md  dashboard.html     derived; safe to delete
```

`history.jsonl` is the record. Each event has `seq`, `type`, `time` and `epoch`. `runs/` is ignored by
git, so move the store elsewhere with `--store` to share it.

## Tests

```bash
uv run python -m unittest discover -s benchmarks/league_history/tests -t .
```

Unit tests replace the native CLI with a deterministic fake. `TestNative` trains a four-update Gem market
run and drives the real `./alphaarena` through a pass, a forced promotion and the dashboard; it is skipped
when `target/release/alphaarena` is not built. The suite runs as part of `uv run aa test`.

## Limitations

- **One model shape per league.** The native `league` command builds every network from one config.
- **League cost grows fast in multiplayer.** A league of n players at P seats plays C(n, P) tables, each
  `league.games` games: 20 tables for six players at three seats, 56 for eight. Random-play seats make
  long games. Checkpoints left out of a fit by `max_players` keep their rating from the last fit that
  included them, marked "earlier fit"; ratings from different fits are not strictly comparable.
- **Ratings move when the league changes.** Elo is refitted jointly on every pass with the anchor at 0.
  A checkpoint's rating can shift as others join, within its interval if the anchor has enough games.
- **Promotion reuses its seeds.** Every promotion test plays the same held-back validation seeds. Over
  many promotions the champion is selected on them, so confirm a final choice with
  `alphaarena eval --seeds test`.
- **Sequential scheduled looks are not corrected.** Regression checks run for every new checkpoint,
  opponent and seat at the 95% level. Expect occasional false flags on long runs.
- **Training time is what the run recorded.** `elapsed_s` and `env_steps` restart when a run resumes
  from another checkpoint into a new directory; set `steps_offset` and `seconds_offset` for those runs.
- **Latency is measured during evaluation**, on a machine that may be busy, at batch size 1. Compare
  latencies from one machine and one pass, or rerun in a new epoch on a quiet machine.
- **Bots and planners are frozen by name only**, as described above.
- **`latest.aa` needs the native CLI** to read its update when no numbered copy exists. `status` without
  a built binary ignores such a file.
- **No scheduler daemon.** `tick --watch` polls in the foreground; use cron or a job runner for anything
  longer. Checkpoints the trainer prunes between polls are never seen, so keep `train.checkpoint_every`
  a multiple of `schedule.every_updates` and poll more often than checkpoints are pruned.
