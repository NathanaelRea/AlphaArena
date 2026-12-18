# AlphaArena Benchmark Summary (`quick` profile)

- **Suite version**: `1.0.0` (schema v1)
- **Git revision**: `93b99e7-dirty`
- **Generated (UTC)**: `2026-12-17T16:13:08Z`
- **CLI**: `./alphaarena` (no model binaries committed)

## Per-Game Results (Baselines vs Direct Policies vs Planning)

| Case | Draw / Seats | Primary | Random | Reference | Direct Greedy | Direct Sampled | Planning (separate) | Errors |
|---|---|---|---:|---:|---:|---:|---:|---:|
| `toy` | 1p (none) | `win_rate` | 0.208 (n=24) | 0.750 (n=24) | 0.458 (n=24) | 0.208 (n=24) | 0.917 (n=12) | 0 |
| `toy_mp` | 3p (seed_mod_players) | `score` | 0.271 (n=24) | 0.521 (n=24) | 0.292 (n=24) | 0.167 (n=24) | 0.167 (n=12) | 0 |
| `solitaire_draw1` | draw_1 | `win_rate` | 0.000 (n=24) | 0.500 (n=24) | 0.000 (n=24) | 0.042 (n=24) | 0.000 (n=4) | 0 |
| `solitaire_draw3` | draw_3 | `win_rate` | 0.000 (n=24) | 0.167 (n=24) | 0.000 (n=24) | 0.000 (n=24) | 0.000 (n=4) | 0 |
| `deckbuilder` | 1p (none) | `win_rate` | 0.000 (n=24) | 0.375 (n=24) | 0.000 (n=24) | 0.000 (n=24) | 0.000 (n=6) | 0 |
| `hextrade` | 3p (seed_mod_players) | `score` | 0.000 (n=12) | 0.333 (n=12) | 0.000 (n=12) | 0.000 (n=12) | 0.000 (n=6) | 0 |
| `sts2` | external placeholder | — | — | — | — | — | `external_placeholder` | 0 |

## Seed Partitions & Per-Seat Rotations

| Case | Validation | Reserved Test | Train Start | Seating & Opponents | Schema Hash |
|---|---|---|---|---|---|
| `toy` | `0..199` | `90000..92399` | `100000` | 1p `none` vs single-player | `b2de48688505` |
| `toy_mp` | `0..299` | `90000..92399` | `100000` | 3p `seed_mod_players` vs reference, random | `5220da3a206a` |
| `solitaire_draw1` | `0..999` | `90000..92399` | `100000` | 1p `none` vs single-player | `8110ca693af7` |
| `solitaire_draw3` | `0..999` | `90000..92399` | `100000` | 1p `none` vs single-player | `8110ca693af7` |
| `deckbuilder` | `0..499` | `90000..92399` | `100000` | 1p `none` vs single-player | `1adcb60e846c` |
| `hextrade` | `0..999` | `90000..92399` | `100000` | 3p `seed_mod_players` vs reference, random | `6388fd3bc7e4` |
| `sts2` | `0..499` | `90000..92399` | `100000` | external adapter | — |

## Multiplayer Per-Seat Breakdown (Reference Baseline)

- **`toy_mp`** (vs `reference`, fair share 0.333): seat 0 of 3: 0.438 (n=8), seat 1 of 3: 0.625 (n=8), seat 2 of 3: 0.500 (n=8)
- **`hextrade`** (vs `reference`, fair share 0.333): seat 0 of 3: 0.000 (n=4), seat 1 of 3: 0.500 (n=4), seat 2 of 3: 0.500 (n=4)

## Exact Reproduction Command

```bash
python3 benchmarks/run_benchmarks.py run --profile quick --out-json benchmarks/summaries/quick_baselines.json --out-md benchmarks/summaries/quick_baselines.md
```
