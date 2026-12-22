# Cross-Game Validation Harness (Issue #25)

`benchmarks/cross_game.py` exercises the end-to-end AlphaArena workflow across the example suite
and compares the budgeted optimizer (`uv run alphaarena optimize` -> `decision.json`) against
equal-budget PPO control runs (`uv run alphaarena optimize --strategies none`).

## Workflow design

Configured in `benchmarks/cross_game.toml`, each validation pass runs five explicit stages:

1. **Equal-budget PPO control (`--strategies none`)**:
   - Runs `uv run alphaarena optimize CONFIG --strategies none` with `replicas >= 2` independent
     training seeds on the exact same update, step, minibatch, and wall-time budget as the
     optimizer arm.
   - Records independent training variability (`mean`, sample `std`, `min`, `max`, `span`) across
     fresh confirmation replicas, separate from deal sampling noise.
2. **Direct-policy vs online planning separation**:
   - Evaluates both control and winner checkpoints under three separated modes:
     - `direct_greedy` (single-pass EMA argmax),
     - `direct_sampled` (single-pass EMA temperature-1.0 sampling), and
     - `online_planning` (`--player rollout:CHECKPOINT` with `--set plan.worlds=N` wherever
       `sample_hidden` + `snapshot_restore` are declared; never exact-snapshot lookahead).
   - Computes paired seed-matched differences and 95% confidence intervals (`sampled_vs_greedy`
     and `planning_vs_greedy`).
3. **Teacher screening gate before expensive distillation**:
   - Before unlocking the `teacher` distillation strategy, evaluates the candidate teacher
     (`reference` bot by default) on the same validation seeds as the equal-budget PPO control.
   - Computes the paired gain and 95% paired interval (`paired_from_maps`). Distillation is
     unlocked **only** when `diff >= min_paired_gain` and the 95% paired interval lower bound is
     strictly positive (`require_positive_ci = true`). Otherwise distillation is skipped and the
     screening evidence is recorded.
4. **Budgeted optimizer run & baseline retention demonstration**:
   - Runs `uv run alphaarena optimize CONFIG --out DIR --budget-hours ... --updates ... --games ... --replicas ... --strategies ...`
     and ingests `DIR/decision.json`, recording per-option replica variability, crossed paired
     intervals (`evidence`), per-game regressions, actual wall/CPU/peak-MB/env-step costs, and
     assistance flags (`history`, `lookahead`, `search`, `shaping`, `teacher`).
   - Runs a dedicated **baseline-retention check** (`uv run alphaarena optimize ... --minimum 0.99`)
     and verifies `decision.json["winner"] == "control"` (`retained_baseline = true`), proving
     the optimizer retains the baseline when candidates lack sufficient paired evidence.
5. **Held-out game transfer (`hextrade`)**:
   - Development games (`toy`, `toy_mp`, `solitaire_draw1`, `solitaire_draw3`, `deckbuilder`)
     select the frozen transfer strategy set (`select_transfer_strategies`).
   - `hextrade` is held out from strategy selection and evaluated strictly with the frozen
     transfer strategies against equal-budget PPO control, reporting per-seat rotation scores,
     paired intervals, costs, assistance, and any regressions separately.

## Exact commands

Run these commands from the repository root after `uv run aa build`.

```bash
# Inspect the exact command plan without running training
python3 benchmarks/cross_game.py plan --profile quick

# Run the quick CI cross-game harness across development games + held-out hextrade
python3 benchmarks/cross_game.py run --profile quick \
  --out-json benchmarks/summaries/quick_cross_game.json \
  --out-md benchmarks/summaries/quick_cross_game.md

# Run the opt-in full cross-game validation suite
python3 benchmarks/cross_game.py run --profile full \
  --out-json runs/cross_game/full_summary.json \
  --out-md runs/cross_game/full_summary.md
```

These shorter examples exercise the same stages on toy. The harness plan prints every override.

```bash
# Equal-budget PPO control (--strategies none)
uv run alphaarena optimize configs/toy.toml --out runs/xgame/toy-control \
  --budget-hours 0.05 --updates 1 --games 6 --replicas 2 \
  --strategies none --set train.steps_per_update=32 --set train.minibatch=16

# Candidate optimizer search (-> decision.json)
uv run alphaarena optimize configs/toy.toml --out runs/xgame/toy-opt \
  --budget-hours 0.05 --updates 1 --games 6 --replicas 2 \
  --strategies size,ppo --sizes tiny --set train.steps_per_update=32 --set train.minibatch=16

# Baseline retention check (--minimum 0.99 -> winner == "control")
uv run alphaarena optimize configs/toy.toml --out runs/xgame/toy-retain \
  --budget-hours 0.05 --updates 1 --games 6 --replicas 2 \
  --strategies ppo --minimum 0.99 --set train.steps_per_update=32 --set train.minibatch=16
```

Included quick-profile summaries (without model binaries):
- `benchmarks/summaries/quick_baselines.json` and `benchmarks/summaries/quick_baselines.md`
- `benchmarks/summaries/quick_cross_game.json` and `benchmarks/summaries/quick_cross_game.md`

## Optional capabilities and limits (without requiring StS2)

- **StS2 is never required**: `benchmarks/cases/sts2.toml` is an `external_placeholder`
  (`enabled = false`). Every core benchmark and cross-game validation check runs and passes
  using only the bundled simulators (`toy`, `toy_mp`, `solitaire`, `deckbuilder`, `hextrade`).
- **Fair online planning (`sample_hidden`)**: Online rollout planning (`--player rollout:CHECKPOINT`)
  requires both `sample_hidden` and `snapshot_restore` in the simulator schema. If a simulator
  does not advertise `sample_hidden`, the harness reports `status = "capability_unavailable"` (or
  uses `target/release/solitaire-search-report` on Klondike if built with `uv run aa tools`) and
  refuses unfair exact-snapshot lookahead.
- **Optional GPU & remote actors**: Quick CI runs default to `cpu` for determinism and
  portability. GPU acceleration (`--set train.device=gpu`) accelerates dense projections; remote
  bridge actors (`[train.bridge]`) are optional and verified separately.
- **Quick-profile statistical limits**: Quick CI runs use tiny budgets (`1` update, `6`–`12`
  games, `2` replicas) to validate pipeline correctness, cost/assistance accounting, baseline
  retention, and zero errors in seconds. Use `--profile full` (larger splits, `>= 3` replicas,
  full model sizes) for statistical claims about learning gains.
