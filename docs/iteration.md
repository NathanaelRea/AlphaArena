# Does learning from search pay for the simulator calls?

Use the game's current policy to guide a planner, then train a student from the
planner's decisions. Repeat with the new checkpoint. This experiment compares that
loop against continued PPO on the same initial weights. It evaluates each final
player directly, without a planner.

```bash
python3 -m benchmarks.iteration configs/pushbox.toml --out runs/iteration/push-v2 \
  --steps 49152 --games 240 --worlds 1 --rounds 3 --ablate \
  --seed 4000 --replicas 6 --eval-start 2000
```

Run from the repository root after `uv run aa build`. Repeat the same command after
an interruption. Completed training rounds have checkpoint hashes and parent
receipts. Incomplete rounds retry in a separate directory. Final evaluations run
again. Use a new directory if you change the experiment.

## What to compare

Each replica starts with one warmup (eight updates by default). Each arm continues
from its own previous checkpoint after the first fork. The arms use paired training
seeds with fresh streams each round. Demos come from a separate training range.

- **PPO** spends the entire per-round target on training.
- **Hybrid** spends a fraction (`--share 0.25` by default) on demonstration collection,
  including the planner's simulation steps. The remaining steps train with PPO and
  imitation. Each round uses the previous hybrid checkpoint as the teacher's policy.
- **Reduced** runs only with `--ablate`. It deducts the actual generation charge of
  that round from PPO's target and receives no labels. This helps distinguish the
  value of imitation from the effect of doing fewer PPO updates.

Read `report.md` and `report.json`. Check realized costs, since training ends on
update boundaries. The primary comparison requires every full-budget round within
10% of target and paired totals within 10% of one another. The ablation requires
each pair's realized training steps within 10%. A mismatch blocks a strength verdict.
Simulator steps and seconds measure different costs. Wall times include evaluation.

Intermediate results use the first validation panel. Only final checkpoints play
the confirmation panel. The [paired comparison](validation.md) accounts for both
training seeds and shared games, grouping both seats of chess and skirmish openings.
The ablation uses two comparisons with a family confidence target of 95%.
The intervals can extend beyond the possible score range with very few replicas.

## Requirements

Use a clean distillation config with public observations, history off, no exact
lookahead and no true-deal diagnostics. The simulator must support snapshot restore
and hidden-world sampling. `--planner rollout` is the default. `mcts` additionally
needs observation keys and `beam` needs a heuristic value. Set `--worlds` and
`--sim-steps` for planner cost. Keep the configured self-play and reward settings
in mind when attributing gains. The driver checks the teacher's checkpoint,
sampled-world provenance, recorded charges and actual use of imitation labels.

The initial [Pushbox](pushbox.md) pilot used three training seeds starting at 3000,
the default validation range, and the same command above without `--ablate`.
PPO solved 60.8% versus 14.2% for hybrid. The paired 95% interval on the change
was −111.2 to +17.9 percentage points. This small pilot gave no evidence to adopt
the extra search cost as a default.
