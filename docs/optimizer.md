# Budgeted experiments

Run `uv run alphaarena optimize` from the repository root. The optimizer uses
Python 3.12 from the build environment and its standard library. Training, inference and
game simulation still run in native processes. Existing commands work without Python.

## First run

```bash
uv run alphaarena optimize configs/toy.toml --out runs/toy-opt \
  --budget-hours 0.05 --objective win-rate --inference-budget-ms 10 \
  --strategies size,ppo,exploration --updates 2 --games 12 --replicas 3 \
  --set train.steps_per_update=32 --set train.minibatch=16
cat runs/toy-opt/decision.md
jq '{winner,checkpoint,selection,failures}' runs/toy-opt/decision.json
```

For a longer run, omit `--updates`. The optimizer measures a control pilot, estimates how
many updates fit across the selected arms and independent replicas, and stores the target
in `allocation.json`. The outer budget remains in force even if that estimate is wrong.
Use `--dry-run` to inspect a plan before training. To resume an interrupted run, repeat
the same command with `--resume`. You may increase the cumulative hours. Completed tasks
retain their receipts and completed branches retain their checkpoints. Use a fresh
directory for a changed config, binary, optimizer implementation, C ABI library, search space
or validation design.

The [toy](examples/optimizer/toy.json) and [Solitaire Draw 3](examples/optimizer/solitaire.json)
manifest excerpts show the request, control, eligible recipes, skips and seed assignments.
These excerpts omit host details and resolved defaults. Generate complete manifests with

```bash
uv run alphaarena optimize configs/toy.toml --out runs/toy-plan --dry-run \
  --budget-hours .05 --games 6 --updates 1 --strategies size,ppo
uv run alphaarena optimize configs/solitaire.toml --out runs/draw3-plan --dry-run \
  --budget-hours 12 --objective strongest --inference-budget-ms 10 \
  --set settings.eval.draw=3 --strategies ppo,memory,hints,search
```

The launcher never edits your config. Inspect `patch.json` and apply only the settings you
approve. The selected player's checkpoint, complete recipe and evaluation argument vector
are in `deploy/NAME/`. A planner also needs the specified search algorithm at inference.
Run the argument vector from the same checkout to replay validation. Only after freezing
your choice, append `--seeds test` to that vector for final scoring. Keep the resulting
scores outside the experiment directory. Do not use them to select a different model.

## Automatic size selection

Use a scratch comparison to test the configured network against its two nearest
alternatives. For example, allow three minutes of native training per branch
within a one-hour experiment, including three confirmation replicas per finalist.

```bash
uv run alphaarena optimize configs/hextrade.toml --out runs/hextrade-size \
  --strategies size --sizes auto --budget-hours 1 --seconds 180 \
  --replicas 3 --games 96 --objective strongest
```

The optimizer resolves the model after `--set` edits. It orders presets by
`n_layers * d_model²`, an approximation to transformer block weight count at
fixed feed-forward multiplier. It takes one smaller and one larger preset, or
two on the available side at an endpoint. For Hextrade's 128 × 3 control this
selects 96 × 3 and 160 × 4. Head hidden width is twice the candidate width.
`--dry-run` shows the exact overrides without training.

Both neighbors survive the grace cutoff. The ordinary screening limits,
confirmation reserve and cumulative deadline still apply. With only the size
strategy and the default two finalist slots, both successful candidates within
the latency limit get independent confirmation against the control if time
allows. The objective ranks confirmed gains. A smaller model with inconclusive
evidence cannot displace the control. Use `--objective training-efficiency`
with a fixed step target to favor shorter training among confirmed alternatives.

Compare actual parameter counts, scores, training times and p95 latency in
`decision.md` or `decision.json` under `selection.size_screen`. Screening uses
one training seed. Check the confirmation intervals and failures before
adopting the patch. Repeat in a fresh directory with `--steps` in place of
`--seconds` to distinguish sample efficiency from throughput.

## Testing the history window

With history enabled, a scratch run using `--strategies memory` compares the
configured window against disabling it and doubling its length up to 64 actions.
At the upper limit only the ablation runs. With history off, the alternative
enables it at the configured length. Even a mixed strategy screen keeps both memory alternatives
through the first cutoff because early scores can be close to guessing.
[The recall experiment](diagnostics.md#can-the-optimizer-repair-the-recall-failure)
tests whether this recovers information that otherwise drops out of view.

## Trial design

- The unchanged control always runs. `--strategies none` measures just that control.
  Choose a comma-separated subset of `size,sampling,architecture,ppo,exploration,reward,hints,memory,critic,selfplay,teacher,search,longer`.
  Unsupported alternatives and failed branches have separate explanations.
- Choose explicit presets from `micro,compact,light,tiny,base,standard,small,wide,deep,medium,large,xl`
  or use `--sizes auto` alone. Only tiny is enabled by default. Presets span
  32 × 1 through 768 × 12. Counts depend on the schema. Each evaluation records the actual count and float32 weight bytes. Peak RSS
  also includes optimizer state, activations and workers. Set `--memory-mb` to bound RSS.
- Compare equal update counts with `--updates`, environment step targets with `--steps`,
  or native training seconds with `--seconds`. The last two stop at the next update boundary
  because actors finish whole games. Check the measured overshoot in each summary.
  The longer control deliberately doubles the target. `--grace` sets the initial updates
  before halving. One model variant can continue despite a slow start. A combination is
  tried only after each of its factors has beaten the control in screening.
- Start from scratch by default. Use `--checkpoint RUN --start continue` to retain optimizer
  state or `--checkpoint RUN --start warm` to reset it. Both retain weights, version and
  ancestry. Shape changes require scratch comparisons. The loader checks input signatures,
  and manifests record added and removed inputs. A continuation tests independent further
  training streams from the same parent, so it cannot estimate variation in the parent.
- The profiler uses training seeds. The first and last `--games` entries of the configured
  validation pool are disjoint selection and confirmation sets. One deal is one observation,
  averaged across the fixed opponent panel. Seats rotate by seed. Opponent RNG and settings
  are matched. The optimizer freezes the list of finalists before running confirmation.
  Each finalist must beat a fresh control across `--replicas` paired training streams.
  It exports replica one by design. It never picks the best confirmation seed.
- `--minimum` sets the worthwhile gain. The [paired estimator](validation.md) includes
  uncertainty across training replicas and deals. A small pilot can have a very wide
  interval. Only an improved recipe can replace the baseline. If nothing satisfies the
  hard limits the winner is null. A partial confirmation can only retain the control.
- `win-rate` scores outright wins. `strongest` uses game scores with latency and memory
  as tie breakers. `single-pass` also excludes online search and lookahead.
  `training-efficiency` favors the cheapest confirmed option on the score/time frontier.
  The inference limit applies to measured p95 decision time at batch one on the eval device.
  It is an empirical constraint, not a hard real-time guarantee.
- `--teacher SPEC` can be repeated. The default is the reference bot when available.
  Only strong paired screening evidence unlocks training-data generation. A hybrid student
  is evaluated without calling its teacher. Teacher generation consumes the same
  step or time allocation as student training. Use `--set teacher.information=public` to
  exclude teachers with private access. Supply a public scalar using `--potential TYPE.FIELD`
  and `--potential-weight` to try potential shaping.
- Pass `--history runs/previous` to prioritize compatible recipes from prior confirmations.
  The optimizer only reorders allowed candidates. It retains the cold-start control.
  `--no-history` disables this. Inspect `proposals.json` for evidence and contributing runs.

## Two-size CPU check

Run the same scratch comparison once for a fixed environment-step target and once
for a fixed time target. These small allocations exercise bookkeeping and give
little evidence about relative strength.

```bash
common=(configs/toy.toml --budget-hours .05 --objective training-efficiency
  --inference-budget-ms 10 --games 6 --replicas 2 --strategies size --sizes tiny
  --set train.steps_per_update=32 --set train.minibatch=16 --set train.n_actors=1)
uv run alphaarena optimize "${common[@]}" --out runs/by-steps --steps 64
uv run alphaarena optimize "${common[@]}" --out runs/by-time --seconds .3
jq '.options[] | {name, parameters, training_s, evaluation_s, peak_mb, p95_ms, curve}' \
  runs/{by-steps,by-time}/decision.json
```

On the toy schema the control had 127,130 parameters and the alternative had
197,306. The first replica completed 72 and 73 steps respectively in the
64-step run. The excess comes from finishing complete games in an update.
The control was retained under both limits. Each replica's metrics file has
per-update throughput and learning curves. Training time includes process
startup and any teacher generation. Evaluation has a separate time column and
also counts against the overall budget.

## Artifacts and costs

`experiment.json` contains the request, resolved defaults and overrides, simulator schema,
build and config hashes, seeds, limits and checkpoint ancestry. Branches use
`STAGE/NAME/REPLICA/manifest.json`. Replica zero is for screening. An atomic manifest
tracks status, training curves, paired scores, seat and opponent breakdowns, assistance,
device, costs and checkpoint hash. The [ledger](budget.md) charges each subprocess attempt,
including failed trials, diagnostics, teacher work and evaluation. The validation reserve
defaults to 40 percent. CPU and wall seconds and peak resident memory are separate from
strength. GPU time is unknown. The reported step counts are for recorded work and exclude
unreported partial jobs and internal diagnostic simulations.

```bash
uv run alphaarena optimize history runs --rebuild --game toy_duel --max-seconds 300
uv run alphaarena optimize history runs --assistance history
```

The index is disposable. Rebuilding imports old run summaries with unknown fields set to
null. Test records are excluded. Use a separate directory per concurrent optimizer.

## Onboard a simulator

Start with a v1 schema and a config as in [the protocol](protocol.md) and [configuration
reference](config.md). Provide at least twice as many distinct validation seeds as the
requested deal count. Keep the reserved test interval below the training range and outside
validation. Check the simulator and the smallest PPO arm first.

```bash
uv run alphaarena schema configs/toy_mp.toml --json -
uv run alphaarena check configs/toy_mp.toml --games 4 --json -
uv run alphaarena optimize configs/toy_mp.toml --out runs/market-opt \
  --budget-hours .05 --updates 1 --games 6 --replicas 2 --strategies selfplay,ppo \
  --set train.steps_per_update=32 --set train.minibatch=16
```

Reference play, public hint groups, critic-only fields, snapshots and sampled worlds are
optional. Without a reference player multiplayer evaluation can use random opponents.
Declare planning capabilities only if the acting seat's knowledge and past observations
are preserved. The optimizer excludes exact hidden-snapshot lookahead. No external game,
teacher, GPU or game-specific Python adapter is required.
