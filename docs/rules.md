# Screen a rule change for first-seat balance

Run from the repository root after `uv run aa build`. Choose one multiplayer simulator
setting, a control value, and one or more candidate values. Use a fresh output directory.

```bash
python3 -m benchmarks.rules configs/skirmish.toml \
    --rule opening --base standard --variants guard handicap slow \
    --games 256 --player reference --out runs/skirmish-rules
```

The same policy plays every seat through native `eval --seat 0 --player X --opponent X`.
Use `reference` (default), `random`, a model checkpoint or a finished run directory.
The tool copies the checkpoint once, records its SHA-256 digest and disables exact-state
lookahead. A shared policy controls player strength across seats. Random decisions may
still differ between seats.

## Design

- `--games` counts validation seeds per retained setting across both stages. The example
  screens the control and three candidates on 128 seeds each. It then checks the control
  and at most one challenger on the next 128 seeds. Supply `--offset` to start later in
  the validation split. Keep reserved test seeds for final scoring.
- The control is always eligible. The setting with the smallest absolute gap between
  mean seat-zero score and `1 / players` wins screening. The control wins ties, followed
  by the first listed candidate. If the control wins, only the control runs again.
  `selection.json` records the choice and expected direction before confirmation starts.
- Every setting uses the same seeds and other game settings within a stage. Chess and
  Skirmish group seeds 2k and 2k+1 into one sampling unit for shared or mirrored boards.
  They need even offsets and game counts divisible by four. Other games use one unit per
  seed. For a genuine paired-board comparison, the simulator must generate the same board
  for a given seed across rule values. This tool checks settings and seeds, and cannot
  verify the simulator's board generation or subsequent chance events.
- The game must use a fixed number of seats and final score vectors summing to one.
  The tool rejects errors, incomplete pairs and mismatched settings. Use a real game
  rule. Changing a bot setting would instead measure an opponent intervention. Changing
  the opening generator itself can change the distribution of boards.

## Read the result

`report.md` shows the full score vector, seat-zero wins, shared outcomes, mean game
length in decisions and signed change from control. Positive gap reduction means the
new seat-zero score is closer to fair. The JSON report includes paired changes in
game length, the count of changed score vectors, and raw evaluation file names.

The frozen `winner` is a screening result. Only the independent confirmation panel
determines the `recommendation`. Write A for control seat-zero score, B for candidate
score, f for fair share, and d for the sign of the screening control's advantage.
The check needs positive lower interval limits on **both** paired contrasts.

| Contrast | Interpretation |
|---|---|
| d × (A − B) | Change in the intended direction |
| d × (A + B − 2f) | Remaining distance to an equal and opposite imbalance |

A candidate that moves past fair share by more than the original advantage fails
the second test. `confirmed_closer` means both checks passed. `inconclusive` retains
the control, as does `no_screening_improvement`. None of these outcomes proves that
the game is balanced.

Intervals are approximate two-sided 95% paired Student-t intervals across seed blocks.
For one block or constant differences, score contrasts use conservative bounded
Hoeffding intervals and step changes omit the interval. Screening intervals are
exploratory. Confirmation assumes independent blocks and a single frozen choice.
Repeatedly checking the same confirmation panel or selecting among many policy runs
weakens this evidence.

The experiment tests a fixed policy. Check other seats, game length and outcomes,
repeat with different policies and retrain under the new rule before adopting it.

Run the tests with `python3 -m unittest discover benchmarks/rules`.

## Verify the change after learning

For a screen that returned `confirmed_closer`, run the following from the
repository root. Leave enough contiguous validation games in the config after
the confirmation panel. The [Skirmish script](../benchmarks/rules/skirmish.sh)
sets up the full experiment including the screening stage.

```bash
python3 -m benchmarks.rules.adapt runs/experiment/screen --out runs/experiment/adaptation \
    --seed 8000 --replicas 6 --steps 420000 --games 1024 --jobs 2
```

Use a simulator that accepts the same rule in training and evaluation. The
runner checks the frozen choice, control settings and seed bounds. It trains
from scratch twice per seed, alternating which rule trains first. Each run must
reach the step budget within 10%, without skips, errors or truncations. A plan
records the config and screen digests before training. The receipts record
checkpoint hashes. Rerun the command to reuse completed training jobs and
regenerate evaluation traces. Incomplete training directories require a fresh
run or recovery before reuse. Use `--train-only` to stop before evaluation.

Every checkpoint plays both rules, using greedy self-play in every seat.
The four combinations separate an immediate rule effect from the behavior of
models trained with the rule. The primary comparison uses the two combinations
in which training and play agree. The [paired estimator](validation.md) handles
variation across training runs and shared opening blocks. Both directional gain
and overshoot margin must have positive lower limits. Each uses a 97.5%
interval, and zero observed variation is inconclusive. This adjustment covers
the two contrasts in one experiment. It does not correct for choosing among
multiple separate experiments.

`report.json` includes the recorded traces' locations, replay counts, shared
outcomes, per-seat scores and training receipts. The [auditor](audit.md) replays
every game through the simulator protocol. Inspect unusually high win rates,
per-run variability, draws and length before acting on a mean. A change can
pass the statistical check while **transferring a forced win** to the other
player. See the [Skirmish case study](results/skirmish-adaptation.md).

The adaptation report also averages each terminal scalar from the measured seat.
For example, a binary `capture` scalar gives the fraction of games ending that way.
A time-limit ending can still award a win on tiebreaks. Count it separately from
a draw. Use the raw JSON traces to inspect individual outcomes.

For Relay Skirmish, `python3 -m benchmarks.rules.relay RUN` stratifies every
combination by whether the standard opening allows an immediate scoring dash.
`python3 -m benchmarks.rules.layouts configs/skirmish.toml --out runs/layouts.json`
finds one representative seed for each of the 2,400 layouts by comparing frame
bytes. Pass the file to `eval --seeds runs/layouts.json` with an explicit
`--seat 0` and again with `--seat 1`. Every representative seed is even.

## Screen several rules with retrained players

Use `benchmarks.rules.search` when fixed-policy screening could miss a change
that needs a different strategy. Supply the allowed range of each outcome in a
JSON object such as [these example limits](../benchmarks/rules/skirmish-limits.json).
The keys can include terminal scalars, `shared` for shared outcomes and
`mean_steps` for decision count. Set them before training. The command accepts
categorical game rules, a fixed player count and contiguous validation seeds.
It uses the same final checkpoint in every seat and replays the entire panel.

A candidate must pass every limit on the mean across training seeds. Among
those passing, the tool minimizes the mean absolute difference between the
first seat's score and equal share, taking the absolute value separately for
each trained policy. A winner may still have an unacceptable first-seat bias.
The limits constrain averages, so inspect individual seeds, opponents and
layouts too. A missing winner means no candidate qualified.

The [worked example](results/skirmish-search.md) covers the search, an exact
check on every opening, and a round robin with independently trained players.
Only the screen is intended for other games. The exhaustive solver and layout
analysis rely on Skirmish rules and the Skirmish observation format.
