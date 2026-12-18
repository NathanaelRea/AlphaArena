# Simulator Onboarding Guide

This guide explains how to integrate a new game simulator (in Rust via `aa-sim` or in any
language via the out-of-process `pipe` / `socket` protocol, including future external adapters
such as Slay the Spire 2) into AlphaArena's training loop, versioned benchmark suite, and
cross-game validation harness.

## 1. Choose a transport

AlphaArena talks to every simulator through Protocol v1 (`docs/protocol.md`):

| Transport | Config `[simulator]` | Best for |
|---|---|---|
| `capi` | `kind = "capi"`, `library = "target/release/libaa_<game>.so"` | Native Rust games built on `crates/aa-sim` (fastest in-process batching). |
| `pipe` | `kind = "pipe"`, `command = ["/path/to/adapter", "--stdio"]` | External simulators or mods in any language (Python, C#, C++, Java, Go), e.g., StS2. |
| `socket` | `kind = "socket"`, `socket = "/tmp/<game>.sock"` | Long-lived external game processes managed independently. |
| `mojo` | `kind = "mojo"`, `module = "..."` | Built-in Mojo test simulators (`toy`, `toy_mp`). |

For a new Rust simulator, follow `crates/aa-sim/README.md` and use `games/deckbuilder`
(single-player) or `games/hextrade` (multiplayer) as a template.

## 2. Enforce determinism, perspective, and hidden-information hygiene

1. **Deterministic RNG**: Seed all randomness from the reset `seed` and `settings`. Same seed,
   settings, and action sequence must produce byte-identical frames.
2. **Acting-seat perspective** (multiplayer): Encode every frame relative to `to_play` (`rel = 0`
   for the acting seat, `1..P-1` in turn order).
3. **Privileged hidden state**: Hidden information (draw pile order, face-down cards, upcoming
   enemy RNG, opponent hands) must be omitted from public fields or marked `privileged = true`
   (visible to the critic only, never the policy). Sort hidden piles so entity order does not
   leak hidden state.
4. **Optional capabilities**: Advertise only capabilities your simulator honestly implements:
   - Core: `deterministic_seed`, `snapshot_restore`, `reference_bot`, `json_frames`, `describe`.
   - Planning & history (optional): `sample_hidden` (required for fair online planning with
     `--player rollout:CHECKPOINT`), `observation_key`, `state_key`, `terminal_proof`,
     `heuristic_value`.
   - **Never** use exact-snapshot lookahead (`hints.lookahead.enabled=true`) as a fair benchmark
     on hidden-information games; implement `sample_hidden` instead so rollouts sample compatible
     hidden worlds.
5. **Error containment**: Catch per-game rule panics and return `status = -1` with an error
   message so one failing game never corrupts other environments in a batch.

## 3. Create a game config with disjoint seed partitions

Create `configs/<game>.toml` (see `docs/config.md`):

```toml
[simulator]
kind = "pipe"
command = ["/path/to/mygame-adapter", "--stdio"]

[settings.train]
difficulty = [0, 1]

[settings.eval]
difficulty = 0

[seeds]
train_start = 100000
eval_start = 0
eval_count = 500
test_start = 90000
test_count = 2400

[reward]
win = 1.0
loss = 0.0
```

Keep `[eval_start, eval_start + eval_count)`, `[test_start, test_start + test_count)`, and
`[train_start, ∞)` strictly disjoint. Never tune hyperparameters or select checkpoints on
`--seeds test`.

## 4. Validate the simulator through `uv run alphaarena`

Run all protocol, determinism, and throughput checks before training:

```bash
# Inspect and validate schema
uv run alphaarena schema configs/<game>.toml --json -

# Validate frames, binary/JSON parity, determinism, snapshots, and error isolation
uv run alphaarena check configs/<game>.toml --games 128 --json -
# For a deterministic simulator with snapshots
uv run alphaarena check-determinism configs/<game>.toml --games 4 --snapshot-tests 16 --json -

# Measure simulator throughput (env-steps/sec)
uv run alphaarena bench configs/<game>.toml --envs 32 --seconds 1.0 --json -

# Evaluate random and scripted reference baselines
uv run alphaarena eval configs/<game>.toml --player random --seeds 64 --json -
# Only with reference_bot
uv run alphaarena eval configs/<game>.toml --player reference --seeds 64 --json -
```

## 5. Register a versioned benchmark case

1. Copy an existing manifest in `benchmarks/cases/` (e.g. `benchmarks/cases/deckbuilder.toml`
   for single-player or `benchmarks/cases/hextrade.toml` for multiplayer) to
   `benchmarks/cases/<game>.toml`.
2. Fill in `case_id`, `case_version`, `[simulator]`, `[rules]`, `[settings.*]`, `[seeds]`,
   `[seating]` (use `rotation = "seed_mod_players"` and ensure `eval_games` is divisible by
   `eval_players` for multiplayer), `[opponents]`, `[baselines.*]`, separated
   `[policies.{greedy,sampled,planning}]` (with `forbid_exact_snapshot_lookahead = true`),
   `[budgets.{quick,full}]`, and `[metrics]`.
3. Add `"cases/<game>.toml"` to `benchmarks/suite.toml`.
4. Validate and run the quick benchmark for your new case:

```bash
python3 benchmarks/run_benchmarks.py validate --check-schema
python3 benchmarks/run_benchmarks.py run --profile quick --cases <game>
```

## 6. Onboard into cross-game validation

To evaluate the new game with equal-budget PPO control, teacher screening, budgeted optimizer
search (`uv run alphaarena optimize`), baseline retention, and direct-vs-planning separation:

```bash
python3 benchmarks/cross_game.py run --profile quick --dev-cases <game> --held-out-cases hextrade
```

To use the new game as a **held-out transfer game**, keep it out of `development_cases` in
`benchmarks/cross_game.toml` and pass `--held-out-cases <game>`.

### External adapter example (StS2)

`benchmarks/cases/sts2.toml` defines the placeholder contract for a future external Slay the Spire 2
adapter (`status = "external_placeholder"`, `enabled = false`). Once an external adapter implements
Protocol v1 over `pipe` or `socket`, point `configs/sts2.toml` at the adapter command, run
`uv run alphaarena check configs/sts2.toml`, and flip `status = "active"`, `enabled = true` in a local
or dedicated branch without modifying any core AlphaArena training or evaluation code.
