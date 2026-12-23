# Compare network sizes on a common training budget

Run these commands at the repository root after `uv run aa build`. Each arm
trains once and the experiment evaluates every saved checkpoint on the same
validation games. A fresh output directory prevents mixing runs.

```bash
python3 -m benchmarks.scaling configs/diagnostic_delay.toml --out runs/scale-delay \
  --sizes micro,compact --games 64 --seeds 1,2 --steps 6144 --every 1
python3 -m benchmarks.scaling configs/diagnostic_delay.toml --out runs/scale-time \
  --sizes micro,compact,light --games 128 --seeds 1,2,3 --seconds 5 --every 5
python3 -m unittest benchmarks.scaling.test_scaling
```

For interrupted native runs, repeat the same command with `--resume`.
The saved plan checks the configuration, resolved settings, selected sizes,
engine, simulator library and budget. Completed arms must match hashes of
the training metadata and versioned checkpoints. The runner repeats offline
evaluation and preserves incomplete training folders under `interrupted-*`
before restarting those arms from scratch. This keeps the full budget for a
time-limited arm. Only local C ABI simulators support resumption.

## How to read a curve

Use `report.md` for checkpoint scores and final means. `report.json` adds
throughput, configuration and binary hashes, and exact training overrides.
Each size and training seed has a directory with weights, training metrics and
per-deal evaluation files. `commands.log` records the native calls and their output.

- **Sample efficiency.** Use `--steps` to compare final strength at approximately
  the same number of environment decisions. Compare earlier checkpoints to see
  how quickly each size learns.
- **Time efficiency.** Use `--seconds` to give each training run the same time
  target. A larger model may see fewer games. Check actual steps and seconds,
  since the trainer finishes whole updates. The timer uses cumulative training
  seconds in the checkpoint. Offline validation costs extra.
- **Gain rates.** Subtract the score of random play on the identical panel from
  each checkpoint's mean score. Divide by elapsed training seconds or thousands
  of environment steps. These are cumulative gains over random play. They can
  be negative, and naturally shrink after the policy saturates. Inspect the raw
  scores before interpreting either rate.
- **Replicas.** The last table averages final scores and gain rates over the
  requested training seeds, with sample standard deviation for scores. A dash
  indicates a single training seed. No checkpoint is selected using these scores.
  Use the [optimizer](optimizer.md) for an independent confirmation decision.

Each size uses the [optimizer presets](../optimizer/recipes.py) for width,
depth, attention heads and twice-width head hidden size. Other model settings
and the learning recipe come from the config. Training runs sequentially on CPU
with one actor and one thread each for inference and learning. Size order reverses
on alternate replicas. Sizes share the same training stream within a replica.
The start advances by 100 million game seeds per replica. Keep the training seed
list and order fixed across experiments.

The metric is the native game score, including a share for ties. Multiplayer
runs use the native default reference opponent and require complete seat
rotations. The harness checks validation seeds, seats, opponents and settings
against random play. Use configs with contiguous validation seeds and disabled
exact-snapshot lookahead. Other configured assistance such as reward shaping and
history remains active. This is an architecture experiment within a game.
Timing comparisons across concurrent workloads are noisy.

## Diagnostic smoke result

The first command evaluated 12 checkpoints. Both the 20,117-parameter micro
network and the 62,933-parameter compact network won 64 of 64 validation games
on each of two training seeds at the final checkpoint. The 6,144-step target
landed at 6,336 decisions in all four runs. The random baseline won 36 of 64.
This short test checks the measurement path. The task saturated too quickly
to distinguish final playing strength.

## Compare archived checkpoints at similar experience

When you already have runs of different lengths, choose a training budget
before scoring and evaluate a checkpoint near that budget in each run.
Use one native validation JSON file per training seed, keeping the original
run folders and checkpoint paths available. The comparison accepts intermediate
checkpoints. It checks their step counters, model settings, underlying training
recipe and matching validation games. It rejects step spreads above 5%.
Thread counts may differ between sizes and appear in the report. Treat a
difference in that case as a comparison of training recipes.

```bash
python3 -m benchmarks.scaling.compare --control runs/panel/micro-*.json \
    --candidate runs/panel/compact-*.json --looks 1
```

Supply the number of planned comparisons with `--looks`. Training seeds are
paired by ID, starting at the same training stream within each pair. Validation
rows must be in identical order with matching seats, settings and opponents.
The [interval](validation.md) accounts for shared validation games and
variation between training seeds. Zero estimated variation is inconclusive.
The command reads the native results. Run [trace verification](audit.md)
separately. See [Hextrade](results/hextrade-size.md) for an example.

For a matched learning rate comparison, add `--factor lr`. This keeps
architecture, assistance and thread count fixed. The default comparison
still rejects training or evaluation failures. For the [Deckbuilder
experiments](results/deckbuilder-audit.md), use the dedicated descriptive
report to retain explicitly diagnosed cutoffs in the denominator.
