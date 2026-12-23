# Versioned Benchmark Suite (Issue #7)

See [automated playtesting](automated-playtesting.md) for the end-to-end `playtest` command,
counterfactuals, paired rule trials, populations, hardware selection and transfer studies.


AlphaArena maintains a versioned benchmark suite in `benchmarks/` covering the eight built-in game
configurations plus a future external adapter placeholder for Slay the Spire 2 (`sts2`). All
scripts use the Python 3.11+ standard library only and invoke the `uv run alphaarena` launcher
directly. No model binaries (`.aa`, `.pt`) are committed into git; only lightweight, reproducible
JSON and Markdown summaries are stored under `benchmarks/summaries/`.

## Public contract

- **Suite manifest**: `benchmarks/suite.toml` (`schema_version = 1`, `suite_version = "1.1.0"`).
- **Per-case manifests**: `benchmarks/cases/<case_id>.toml`, each versioned independently and
  recording rules, draw mode, hidden-information boundary, disjoint seed partitions, seating and
  per-seat rotations, opponents, random and scripted (`reference`) baselines, separated policy
  modes, quick/full budgets, outcome scalars, and per-game regression tolerances.
- **Disjoint seed partitions**:
  - Training seeds start at `train_start = 100000` and grow monotonically.
  - Validation seeds (`eval_start = 0`, `eval_count` per game) are used for CI suites, sweeps,
    leagues, and optimizer selection/confirmation.
  - Reserved final test seeds (`test_start = 90000`, `test_count per case`) are strictly disjoint
    from both validation and training seeds and are **never** touched by benchmark tuning or CI.
- **Policy separation** (never conflated into one number):
  1. `greedy` — deterministic argmax EMA policy (`eval.greedy=true`, `eval.use_ema=true`), single pass.
  2. `sampled` — seeded stochastic sampling from EMA logits (`--sample --temperature 1.0`), single pass.
  3. `planning` — online planning via `--player rollout:CHECKPOINT` (with `--set plan.worlds=N`)
     **only** when the simulator schema declares `sample_hidden` and `snapshot_restore` (or fair
     public-information `solitaire-search-report` fallback for Klondike). Exact-snapshot lookahead
     (`hints.lookahead.enabled=true`) is explicitly forbidden in benchmark planning policies so
     hidden cards, draw order, or opponent hands cannot leak.
- **Per-game regression reporting**: `benchmarks/run_benchmarks.py compare` evaluates every game,
  policy mode, and opponent **separately** and never hides a regression in one game behind a
  cross-game average (`aggregate_hiding_forbidden = true`).

## Case catalog

| Case ID | Game / Config | Mode / Seating | Validation Seeds | Opponents | Primary Metric | Reference Approx | Status |
|---|---|---|---|---|---|---:|---|
| `toy` | `toy_duel` (`configs/toy.toml`) | 1p, `difficulty=1` | `0..199` | — | `win_rate` | ~0.70 | Active |
| `toy_mp` | `toy_market` (`configs/toy_mp.toml`) | 3p, `seed % 3` rotation | `0..299` | `reference`, `random` | `score` (fair 0.333) | ~0.55 vs random | Active |
| `solitaire_draw1` | `klondike` (`configs/solitaire.toml`) | 1p, `draw=1` | `0..999` | — | `win_rate` | ~0.509 | Active |
| `solitaire_draw3` | `klondike` (`configs/solitaire.toml`) | 1p, `draw=3` | `0..999` | — | `win_rate` | ~0.171 | Active |
| `deckbuilder` | `deckbuilder` (`configs/deckbuilder.toml`) | 1p, `ascension=0` | `0..499` | — | `win_rate` | ~0.323 | Active |
| `idle_factory` | [Idle Factory](../games/idle_factory/README.md) | 1p, 900 seconds | `0..511` | — | `win_rate` | ~0.520 | Active |
| `paperclips` | [Universal Paperclips](../games/paperclips/README.md) | 1p, 100% exploration | `0..127` | — | `speed` | ~0.71 | Active |
| `hextrade` | `hextrade` (`configs/hextrade.toml`) | 3p, `seed % 3` rotation | `0..999` | `reference`, `random` | `score` (fair 0.333) | ~1.00 vs random | Active (held-out transfer) |
| `sts2` | `sts2` (external adapter) | 1p, `pipe`/`socket` | `0..499` | — | `win_rate` | external | `external_placeholder` |

Multiplayer evaluation game counts in both `quick` and `full` profiles are validated to be exact
multiples of `eval_players` (`3`) so every seat receives an equal number of games under
`seed % players` rotation.

## Reproduction commands

Run these commands from the repository root after `uv run aa build`.

```bash
# 1. Validate manifests, seed partitions, policy separation, and live simulator schemas
python3 benchmarks/run_benchmarks.py validate --check-schema

# 2. Quick CI suite (CPU, all active games + sts2 placeholder recorded)
python3 benchmarks/run_benchmarks.py run --profile quick \
  --out-json benchmarks/summaries/quick_baselines.json \
  --out-md benchmarks/summaries/quick_baselines.md

# 3. Opt-in full validation suite (full validation splits and model sizes)
python3 benchmarks/run_benchmarks.py run --profile full \
  --out-json runs/benchmarks/full_summary.json \
  --out-md runs/benchmarks/full_summary.md

# 4. Per-game regression check against a committed baseline summary (exits 1 on regression)
python3 benchmarks/run_benchmarks.py compare \
  benchmarks/summaries/quick_baselines.json \
  runs/benchmarks/candidate.json \
  --fail-on-regression
```

Direct `uv run alphaarena` baseline examples (e.g. Solitaire Draw 1 vs Draw 3 and Hextrade):

```bash
uv run alphaarena eval configs/solitaire.toml --player reference --settings draw=1 --seeds 24 --json -
uv run alphaarena eval configs/solitaire.toml --player reference --settings draw=3 --seeds 24 --json -
uv run alphaarena eval configs/hextrade.toml --player reference --opponent random --settings players=3 --seeds 12 --json -
uv run alphaarena eval configs/toy.toml --player runs/toy --seeds 24 --sample --temperature 1.0 --json -
uv run alphaarena eval configs/toy.toml --player rollout:runs/toy --seeds 12 --set plan.worlds=4 --set hints.lookahead.enabled=false --json -
```

## Automated coverage

```bash
bash tests/benchmarks.sh
# or directly:
python3 -m unittest tests/test_benchmarks.py -v
```
