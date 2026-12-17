# Discovery: Game Profiling, Bottleneck Proposals, and History Recommendations

`optimizer/discovery.py` implements the AlphaArena v1 discovery layer using only the Python 3.11+ standard library and the native `./alphaarena` commands. It covers:

1. **Game profiling (#3)** — machine-readable game dynamics, capabilities, uncertainty, and missing signals collected entirely through the v1 simulator interface.
2. **Bottleneck diagnosis and experiment proposals (#12)** — evidence-backed diagnoses vs testable hypotheses from plateau, training, and mistake reports, emitting ranked recipes with dotted config overrides and expected compute cost.
3. **History-informed recipe recommendations (#23)** — profile-similarity transfer across compatible historical runs with provenance, an explicit cold-start baseline, exploration retention, a disable switch, and a leakage-checked held-out evaluation harness.

---

## 1. Public Contract (`optimizer/discovery.py`)

All entry points accept `config` as a `dict` parsed via `tomllib` with an optional top-level `"_path": str` pointing to the TOML file (or directly as a `str`/`Path`, loaded via `load_config(path)`).

### `profile(config, seed: int = 0, steps: int = 1000, *, ...)`

Operates through the v1 binary pipe simulator protocol (`./alphaarena serve CONFIG --stdio`, or direct pipe for `[simulator] kind = "pipe"`) and optionally invokes `./alphaarena bench` for native throughput.

- **Reserved test seed protection:** Rejects any `seed` inside `[seeds.test_start, seeds.test_start + seeds.test_count)` and skips that range for every internal probe and benchmark. Pass a non-reserved seed such as `seeds.train_start` (default `100000`).
- **Measured quantities:**
  - `episode_lengths`, `action_counts` (including `forced_action_rate`), `observation_sizes` (`frame_bytes`, `entity_count`, `per_entity_type`, `action_slots`, `action_fields`, `max_actions`).
  - `rewards`: terminal `win_rate` (Wilson 95% CI), `mean_score` (95% CI), `tie_rate`, `zero_score_rate`, `shaped_return`, `reward_sparsity`, per-scalar `outcome_scalars`, and `reference_win_rate_gap` (when `reference_bot` is available).
  - `repetition` and `progress`: public-observation repetition rate (`repeated_observation_rate`, `forced_repetition_rate`, `escapable_repetition_rate`, `max_state_revisits`) and varying outcome scalars / delta-shaped fields.
  - `throughput`: native `./alphaarena bench` `steps_per_second`, `games_per_second`, `us_per_env_step`, and `framework_share` (falls back to protocol probe timing when unavailable).
  - `snapshot_cost`: bounded `snapshot_many`/`restore_many`/`release_many` latency distributions (`roundtrip_us`, `snapshot_to_step_ratio`) when `snapshot_restore` is declared; `{"available": false, "reason": ...}` otherwise.
- **Explicit structural reporting:**
  - `capabilities`: explicit booleans for all v1 capabilities (`deterministic_seed`, `snapshot_restore`, `reference_bot`, `json_frames`, `describe`, plus any extra declared capabilities), `declared`, `missing`, `hint_groups`, `disabled_hint_groups`, and lookahead/memory metadata.
  - `multiplayer`: `is_multiplayer`, `players`, `fair_share`, `observed_seats`, `turn_distribution`, `random_seat_scores`, and `reference_play.vs_random`.
  - `hidden_information`: declared `privileged_fields`, `forbid_private_state`, `multiplayer_perspective`, `status`, and an explicit caveat noting that undeclared hidden state cannot be disproven from the schema alone.
  - `randomness`: `deterministic_seed_declared`, `replay_deterministic`, `stochastic_replay_observed`, `initial_state_varies_across_seeds`, and `classification`.
  - `uncertainty` and `missing_signals`: sample counts, truncation counts, `low_sample_warnings`, and `missing_signal_reasons`.

### `diagnose(config, game_profile, report, *, history=None) -> dict`

Analyzes a combined report (or individual `plateau.json`, `report.json`, `metrics.jsonl`, `decisions.jsonl`, or `{"run_dir": "..."}`) across eight dimensions:

| Dimension | Signals inspected |
|---|---|
| `learning_progress` | `plateau.status`, improvement CI, evaluation trajectory |
| `value_calibration` | `explained_variance`, `loss_v`, decision Brier/MSE, `value_drop`, `confident_win` |
| `entropy` | PPO `entropy`, decision probability entropy, branching-normalized entropy |
| `reward_sparsity` | Random/current win rate, `reward_sparsity`, configured `reward.shaping`, outcome scalars |
| `stale_samples` | `stale_steps`, `fresh_steps`, `lag_mean`, `clip_frac`, `approx_kl`, `early_stop`, `dropped_games` |
| `repeated_observations` | Public observation repetition rate, `escape_action_available`, `forced_repetition_rate`, `dead_position_rate` |
| `teacher_disagreement` | `sources.reference_bot`, `reference_regret`, external `teacher` advantage/disagreement |
| `missing_historical_context` | Presence of evaluation history, training metrics, mistake report, decision traces, profile, and prior runs |

- **Diagnoses vs hypotheses:** Findings are partitioned into `diagnoses` (`classification == "diagnosis"`, directly observed from data) and `hypotheses` (`classification == "hypothesis"`, candidate mechanisms requiring controlled trials).
- **Misleading-signal guards:**
  - *Repeated positions without an escape* (`misleading_signals.repeated_positions_without_escape`): detects forced cycles / provably dead states and suppresses local `eval.repeat_penalty` or memory-only loop fixes in favor of upstream credit assignment.
  - *High value accuracy with poor actions* (`misleading_signals.high_value_accuracy_with_poor_actions`): detects an accurate critic paired with poor win rate or high action regret and suppresses naive `train.value_coef` increases in favor of policy/exploration/action-level alternatives.

### `proposals(config, profile, report, *, history=None, use_history=True, ...) -> list[dict]`

Returns ranked experiment proposals sorted descending by `priority`. Each item contains:

- `strategy`: stable strategy identifier
- `overrides`: `dict[str, Any]` using valid dotted AlphaArena config keys (respecting simulator capabilities and `forbid_private_state`)
- `reason`: evidence-backed rationale
- `kind`: `diagnosis_driven` | `hypothesis_driven` | `history_recommended` | `cold_start_baseline` | `exploration`
- `basis`: list of finding IDs linking back to diagnoses/hypotheses
- `expected_cost`: `{relative_compute, estimated_updates, estimated_wall_seconds, inference_overhead, requires_scratch}`
- `priority`: numeric ranking score
- `evidence`: structured supporting metrics
- `contributing_runs`: list of historical run provenance entries (empty when not history-derived)

When `plateau.status == "improving"`, `continue_training` is prioritized first. On plateaus or declines, capability-compatible alternatives are ranked by observed evidence.

### History Recommendations & Transfer Evaluation (#23)

- `profile_similarity(profile_a, profile_b) -> dict`: weighted similarity in `[0, 1]` over normalized structural and dynamic game features with explicit single-player/multiplayer boundary separation.
- `filter_compatible_history(history, target_profile, *, objective=None, budget=None, allowed_assistance=None, exclude_games=None, ...) -> tuple[list[dict], list[dict]]`:
  - Accepts `list[dict]`, JSON/JSONL files, directories of `manifest.json` / `history.sqlite`, or an `sqlite3.Connection` (compatible with `optimizer/store.py`).
  - Filters incompatible same-game versions, objectives, training/inference budgets, disallowed assistance, missing target capabilities, `exclude_games`, and any reserved test split (`split == "test"`, `is_test_split`, etc.).
- `recommend_recipes(config, target_profile, history=None, *, enabled=True, ...) -> dict`:
  - Always includes an explicit `cold_start_baseline` (`overrides: {}`, `is_cold_start_baseline: True`).
  - Retains exploration slots (`is_exploration: True`) alongside similarity-weighted historical picks.
  - Records `contributing_runs` (`run_id`, `game`, `game_version`, `similarity`, `delta`, `score`, `status`, `weight`) on every history-influenced suggestion and deprioritizes negative-delta recipes into `penalized_recipes`.
  - Setting `enabled=False` (or `use_history=False` in `proposals()`) disables history weighting cleanly.
- `evaluate_recommendations(history, held_out_games, *, evaluator=None, compute_budget=2, fixed_baseline_recipes=None, ...) -> dict`:
  - Compares history-recommended candidates against a fixed starting recipe on held-out games under equal compute (`equal_compute_verified`).
  - Excludes all held-out games and all reserved test splits from history (`leakage_verified`).
  - Explicitly records negative transfer (`negative_transfer_count`, `negative_transfer_rate`, `negative_transfer_games`).

---

## 2. Reproduction and CLI Examples

Run commands from the repository root after `make build`. Use `uv run alphaarena` for native CLI workflows:

```bash
# 1. Inspect simulator schema, check protocol invariants, and measure native throughput
uv run alphaarena schema configs/toy.toml --json -
uv run alphaarena check configs/toy.toml --games 20 --seed 100000 --json -
uv run alphaarena bench configs/toy.toml --seconds 1.0 --seed 100000 --json -

# 2. Train a short baseline and generate plateau + mistake reports
uv run alphaarena train configs/toy.toml --run-dir runs/discovery-toy --set train.total_updates=20
uv run alphaarena plateau runs/discovery-toy --json runs/discovery-toy/plateau.json
uv run alphaarena report configs/toy.toml --checkpoint runs/discovery-toy/checkpoints/latest.aa --out runs/discovery-toy/report

# 3. Profile single-player and multiplayer games and generate ranked proposals in Python
python3 - <<'EOF'
import json
from optimizer import discovery

cfg = discovery.load_config("configs/toy.toml")
prof = discovery.profile(cfg, seed=100000, steps=400, bench_seconds=0.25)
print("Profile:", json.dumps({
    "game": prof["game"],
    "capabilities": prof["capabilities"]["declared"],
    "episode_mean": prof["episode_lengths"]["mean"],
    "throughput_sps": prof["throughput"]["steps_per_second"],
    "missing_signals": prof["missing_signals"],
}, indent=2))

props = discovery.proposals(cfg, prof, {"run_dir": "runs/discovery-toy"})
for p in props[:3]:
    print(p["strategy"], p["overrides"], "->", p["reason"])
EOF

# 4. Run the automated test suite for #3, #12, and #23
python3 -m unittest tests/test_discovery.py -v
```
