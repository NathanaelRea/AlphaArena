# Train and audit a player

Start with a simulator and a configuration. The [onboarding guide](simulator-onboarding.md)
explains how to connect a game. Build once with `uv run aa build`, then run from the repository root.

```bash
./alphaarena solve configs/diagnostic_recall.toml --budget 6m --out runs/recall \
  --updates 50 --games 96 --set settings.train.length=10 --set settings.eval.length=10 \
  --set train.learner_threads=2 --set train.actor_threads=1 \
  --set seeds.eval_start=1000 --set train.seed=900
cat runs/recall/solve.md
```

The output includes the chosen checkpoint, an evaluation command that preserves the
player's settings, and a comparison with random and, when available, reference play.
The name `solve` describes the workflow. A successful run can produce a weak player.
Check the score and interval against your game's own quality target.

## How the decision works

1. **Screen.** The [optimizer](optimizer.md) trains the unchanged config, estimates
   the number of updates from a pilot unless you specify a target, and tests edits.
   By default it compares neighboring model sizes, greedy and sampled decisions on
   shared weights, PPO settings, exploration, bounded history, teaching and self-play
   when supported. History trials and automatic size neighbors survive the first
   elimination. A time or memory limit can still interrupt them.
2. **Confirm.** By default, the control and up to two finalists train on three fresh
   seeds and play a separate validation panel. The optimizer accounts for the number
   of edits screened. An inconclusive edit cannot displace the control. The default
   objective is `single-pass`. A reference teacher can have more information than the
   student. Inspect assistance in `deploy/<winner>/recipe.json`. For direct training
   without a teacher, explicitly choose `--strategies size,sampling,ppo,exploration,memory,selfplay`
   and review the starting config's hints, reward shaping and opponent pool.
3. **Freeze.** Export the predetermined first replica of the selected recipe. If control
   confirmation failed, the optimizer can fall back to the screening control. Check
   `decision.md` for incomplete trials. `audit/frozen.json` records the deployed model
   hash, assistance flags and exact command before the first audit game.
4. **Audit.** Play the deployed checkpoint and baselines on a third set of validation
   seeds with identical settings and seats. In multiplayer games the other seats play
   the reference bot when available, otherwise random. The audit reports game scores
   even if you selected by win rate. The paired intervals cover game variation for this
   checkpoint. They exclude variation across training runs. For chess and skirmish the
   two seats of an opening form one observation. An audit result never changes the winner.

Use `--games N` for **each** of three panels. The validation pool must have at least
`3 × N` unique seeds, separate from test and training. Use complete opening pairs for
chess and skirmish, at least four games per panel. Other multiplayer games benefit from
a multiple of the seat count. Ensure your simulator maps distinct seeds to appropriately
independent scenarios. Choosing another recipe after reading an audit consumes that
panel for development. Reserve fresh deals for any subsequent claim.

The report shows the scores of the selected recipe across training runs
before the audit. A strong deployed model can come from an unreliable recipe.
At 99% outright wins overall or in any seat, the report names the player,
shows the denominator and includes a [replay command](audit.md). The same
check applies to the baseline players. Check the sample size and opening
distribution, particularly when the aggregate score looks even.

## Budgets and recovery

`--budget` takes seconds, minutes or hours, such as `300s`, `5m` or `1h`.
The optimizer can use up to 85% of that cumulative native job time. The audit gets
the remainder, including unused selection time. Slow simulators or reference bots
can consume this reserve. The limit applies to charged jobs, excluding Python report
writing and time between invocations. Failed attempts count. See `ledger.jsonl`.

Use `--dry-run` in a separate directory to inspect the schema and proposed trials.
Repeat an interrupted command with `--resume` and the same inputs. You can raise
the cumulative budget. After freezing, resume verifies the configuration, environment,
model and completed audit receipts and finishes missing audit jobs without retraining.
Use a fresh output directory after changing the code, config or simulator.

For more control, use [network scaling](scaling.md) for equal-step comparisons,
[search distillation](iteration.md) for repeated teaching, the [strength ladder](ladder.md)
for difficulty sweeps and [matchups](matchups.md) for opponent and seat effects.

## Inspect likely mistakes

Add `--mistakes 8` to inspect the first eight audit games after freezing a direct
player. Choose a positive count up to `--games`. The [native report](improvement-loop.md)
writes ranked decisions, suggested alternatives and traces in `mistakes/`.
This uses the same total budget and can be expensive on long games. The report
is diagnostic only. Snapshot lookahead can access hidden information. A flagged
alternative is a hypothesis to test. The tool skips this step for search players
because the replay requires a direct policy. Resume verifies the saved traces.
