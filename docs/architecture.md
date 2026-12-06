# AlphaArena architecture

How the code is laid out and how the parts talk. Requirements are in `docs/PRD.md`; the simulator
contract is `docs/protocol.md`; the config file is `docs/config.md`.

## Layout

```
src/alphaarena/
  schema.py        Schema parsing, validation, hash; frame buffer layout (allocate_buffers)
  frames.py        Binary (P2) and JSON (P5) frame codecs, validate_row
  config.py        Game config dataclasses, TOML loading, dotted overrides
  cli.py           `alphaarena <command>` entry point; each command lives in its own module
  sim/             Talking to simulators
    backend.py       Backend implementations: PyO3 module, C library (ctypes), socket/pipe client, JSON-frames wrapper
    vec.py           VecSim: one simulator instance + its frame buffers; the only API the rest of the code uses
    server.py        `alphaarena serve`: wrap an in-process simulator as a P4 socket/pipe server
    check.py         `alphaarena schema` / `alphaarena check`: validation, encoding parity, determinism, snapshots
    bench.py         `alphaarena bench`: steps per second, framework overhead per step
    toy.py           A tiny pure-Python simulator (same interface as a PyO3 module) for tests
  model/
    inputs.py        InputSpec: the model's named inputs from schema + config (norms, dropped hint groups, extra action fields)
    batch.py         Frame buffer rows -> packed tensors (ragged; attention padded only within length groups)
    net.py           PolicyValueNet (M1, M2) and ragged-action helpers (log-softmax, sampling, entropy)
    checkpoint.py    Save/load with weights matched by name (M3) and the schema check (M4)
    device.py        Device choice, ROCm/CUDA feature checks and fallbacks, `alphaarena check-gpu`
  train/
    rollout.py       Trajectories, rewards (terminal + shaping), GAE
    actor.py         Actor process: steps many games, batched inference, sends trajectories
    learner.py       PPO learner (T1): staleness limit, clipped ratios vs behaviour policy, EMA, guarded steps
    bridge.py        Remote actors over TCP (T3)
    run.py           `alphaarena train`: run directory, records, checkpoints, resume (T4)
  eval/
    play.py          Greedy / sampled / reference / random play on seed lists (E1), per-seed CSV (E3)
    sprt.py          Paired sequential probability ratio test (E2)
    compare.py       `alphaarena compare`
    background.py    Background evaluator during training (E4)
    sweep.py         `alphaarena sweep` (T5)
  hints/
    lookahead.py     Generic lookahead hints (H2)
  loop/
    plateau.py       Plateau detection (L1)
    report.py        Mistake report and readable replays (L2, L3)
    trial.py         Hint trials (L4)
games/deckbuilder/   The example game: Rust crate, PyO3 module `aa_deckbuilder`, C ABI, native P4 server
configs/             One TOML config per game
tests/               pytest
third_party/alphadefect/   AlphaDefect sources at 51b6ccb, unchanged, for reference (see NOTICE.md)
```

## Data flow

1. `sim.make_sim(cfg, n_envs)` loads the simulator named in `[simulator]`, reads its schema and returns a
   `VecSim`. `VecSim` owns frame buffers from `schema.allocate_buffers` and fills them with
   `observe(env_ids)` (row `i` = `env_ids[i]`), whatever the backend.
2. `model.inputs.InputSpec.build(schema, cfg)` decides the model's inputs: every schema field not dropped by
   `[model.fields]` or `[hints] disable_groups`, plus extra action fields (lookahead hints, named `la_*`).
   Every input has a stable string name; checkpoints store those names.
3. `model.batch.make_batch(spec, bufs, rows, extra_action_fields=None)` turns rows of frame buffers into a
   packed batch: all entities of all rows concatenated, all actions concatenated, with per-row offsets.
4. `PolicyValueNet(spec, cfg.model)` returns one logit per legal action (packed) and one value per row.
5. Actors step games, record trajectories (frames as packed numpy, actions, behaviour log-probs, values,
   policy version, rewards), and send them to the learner, which runs PPO and publishes weights.
6. Evaluation, sweeps, hint trials and the mistake report are all built on `VecSim` + `PolicyValueNet`.

## Conventions

- Python 3.12, NumPy, PyTorch. Code runs on ROCm and CUDA and falls back to CPU; no CUDA-only calls
  without a fallback (`model/device.py` holds the checks).
- Every command writes what it did as JSON or CSV into a directory, so agents can run the loop unattended.
- A run directory records the config, schema hash, git commit and seeds (`run.json`).
- Files adapted from AlphaDefect carry this header line:
  `# Adapted from AlphaDefect (https://github.com/hmty-CHEN/AlphaDefect-Public, MIT, (c) 2026 Qiyue Chen), <file> at 51b6ccb.`
- Tests: `uv run pytest`. After changing Rust code: `uv sync --reinstall-package aa-deckbuilder`.
