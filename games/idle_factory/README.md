# Idle Factory

Produce 40 million lifetime credits in 900 simulated seconds. The seed sets starting production
and the time of a shift change that doubles output. Both are public. The test split varies these
parameters within the same economy. It does not test unseen technology trees.

From the repository root, run the simulator check and train a CPU policy.

```bash
uv run alphaarena check configs/idle_factory.toml
uv run alphaarena train configs/idle_factory.toml --run-dir runs/factory
uv run alphaarena eval configs/idle_factory.toml --player runs/factory --seeds test
uv run python benchmarks/run_benchmarks.py run --profile quick --cases idle_factory
```

The quick suite exercises plumbing with one training update. Use the config's 50 updates to
measure learning. On 512 validation seeds, random play won 0 games and the reference won 266.

## Decisions and time

The action list contains unlocked orders, including purchases the player cannot afford yet.
For example, with one credit per second and no cash, five drills cost 372 credits.
The agent can commit to that order once. It skips the point at which one drill becomes affordable.
Each quote uses the longer of the cash and science waits, rounded up to whole seconds.
The old rates earn income until purchase. The new rates apply afterwards.

If several orders would cross the shift change, one advance action replaces their common wait.
At the shift the agent chooses again. When no productive purchase fits, it can bank income to
the next boundary. A game has at most two advance actions, regardless of the number of seconds.
The simulator caps machines at 24 per type and resets at three prestiges. Even instantaneous
purchases terminate within 497 decisions. A fixed horizon and gamma of 1 give the same objective
to strategies with different numbers of purchases.

Two drills unlock a lab that generates science. Smelters lead to assembly lines, reactors and
orbital production. The parallel robots branch doubles automated production and unlocks computing,
which quadruples science. A reactor allows prestige. This spends the current balances and
resets the project tree while doubling permanent credit production and increasing science income.
Gross earnings survive the reset.

The observation includes all eight projects, their prerequisites and costs. Actions point into
that table. Locked projects occupy no action slots. Cash and output use natural log of one plus
the value. Action features include the exact elapsed seconds, quantity, costs and production gain.
The log progress scalar provides partial training credit before the first win. Evaluation remains
binary. The milestone scalars use the deadline when a milestone was never reached.

## Longer horizon

The longer scenario sets a 1.5 billion credit quota over 1,800 seconds. It rewards rebuilding
after prestige. To train with examples from the reference bot, run the following command.

```bash
games/idle_factory/train_long.sh runs/factory-long
```

This collects 32 training games, decays imitation weight to zero over 80 updates and finishes
with 20 PPO updates. The script writes demonstrations, checkpoints and validation results under
the specified directory. To test transfer, use the short-run checkpoint in the same economy.

```bash
uv run alphaarena eval configs/idle_factory.toml --player runs/factory \
  --set settings.eval.seconds=1800 --set settings.eval.quota=1500000000
```

## Adapting the pattern

Keep the simulator clock separate from the training step count. Quote every reachable order once
per state and share the quote between the encoder and execution. Collapse identical waits at
interruptions. For a larger catalog, limit actions to the unlocked frontier and expose downstream
dependencies through observations. Measure the frontier size before adding category selection.
The current benchmark uses a flat action list. It does not benchmark thousands of concurrent orders.

Use [elapsed-time discounting](../../docs/config.md) only when the duration is known at decision
time. For example, a discount of 0.99 per minute corresponds to `gamma = 0.9998325084` per second.
Keep gamma at 1 for pure deadline comparisons.
