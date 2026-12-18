# AlphaArena Cross-Game Validation Summary (`quick` profile)

- **Harness version**: `1.0.0` (schema v1)
- **Git revision**: `93b99e7-dirty`
- **Generated (UTC)**: `2026-12-17T16:12:38Z`
- **CLI**: `./alphaarena` (no model binaries committed)
- **Optimizer baseline retention (`--minimum 0.99`)**: `PASS (retained control)` on `toy`

## Development & Held-Out Games: Equal-Budget PPO vs Optimizer (Direct vs Planning)

| Case | Role | Control Replicas (mean ± std) | Teacher Screen Gate | Optimizer Winner | Direct Greedy | Direct Sampled | Online Planning (separate) | Paired Diff (Winner − Control) | Wall (s) |
|---|---|---|---|---|---|---:|---:|---:|---:|
| `toy` | development | 0.333 ± 0.471 (n=2) | SKIP (+0.250) | `control` | 0.500 | 0.167 | 0.667 (rollout) | +0.000 [+0.000, +0.000] | 3.20 |
| `toy_mp` | development | 0.000 ± 0.000 (n=2) | PASS (+0.542) | `control` | 0.000 | 0.250 | 0.000 (rollout) | +0.000 [+0.000, +0.000] | 4.11 |
| `solitaire_draw1` | development | 0.000 ± 0.000 (n=2) | PASS (+0.417) | `control` | 0.000 | 0.000 | 0.250 (rollout) | +0.000 [+0.000, +0.000] | 65.81 |
| `solitaire_draw3` | development | 0.000 ± 0.000 (n=2) | SKIP (+0.083) | `control` | 0.000 | 0.000 | 0.000 (rollout) | +0.000 [+0.000, +0.000] | 36.73 |
| `deckbuilder` | development | 0.000 ± 0.000 (n=2) | SKIP (+0.250) | `control` | 0.000 | 0.000 | 0.000 (rollout) | +0.000 [+0.000, +0.000] | 8.96 |
| `hextrade` | held_out_transfer | 0.167 ± 0.236 (n=2) | PASS (+0.333) | `control` | 0.000 | 0.000 | 0.167 (rollout) | +0.000 [+0.000, +0.000] | 112.77 |

## Transfer Protocol & Held-Out Game

- **Frozen transfer strategies**: `size, ppo`
- **Selection rationale**: all development games retained control; transferring base candidate strategy set to verify held-out safety
- **External optional cases (not required)**: `sts2`

## Per-Game Regressions

- None detected across any development or held-out game.

## Actual Costs & Assistance

| Case | Control Cost (s / peak MB) | Optimizer Cost (s / cpu s / peak MB) | Winner Assistance |
|---|---:|---:|---|
| `toy` | 0.63s / 36.8MB | 1.77s / 0.83s / 36.7MB | `critic=True, hints=True, history=False, lookahead=False, search=False, shaping=False, teacher=False` |
| `toy_mp` | 0.85s / 36.9MB | 2.62s / 1.31s / 36.6MB | `critic=True, hints=True, history=False, lookahead=False, search=False, shaping=False, teacher=False` |
| `solitaire_draw1` | 17.79s / 58.8MB | 31.60s / 30.71s / 58.9MB | `critic=True, hints=True, history=False, lookahead=False, search=False, shaping=True, teacher=False` |
| `solitaire_draw3` | 7.78s / 48.1MB | 17.47s / 16.64s / 55.2MB | `critic=True, hints=True, history=False, lookahead=False, search=False, shaping=True, teacher=False` |
| `deckbuilder` | 2.62s / 32.4MB | 3.95s / 3.17s / 50.7MB | `critic=True, hints=True, history=False, lookahead=False, search=False, shaping=True, teacher=False` |
| `hextrade` | 19.67s / 62.6MB | 82.80s / 79.84s / 84.4MB | `critic=True, hints=True, history=False, lookahead=False, search=False, shaping=False, teacher=False` |

## Exact Reproduction Command

```bash
python3 benchmarks/cross_game.py run --profile quick --out-json benchmarks/summaries/quick_cross_game.json --out-md benchmarks/summaries/quick_cross_game.md
```
