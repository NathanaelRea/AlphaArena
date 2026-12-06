# Notice

AlphaArena adapts code from **AlphaDefect** (https://github.com/hmty-CHEN/AlphaDefect-Public),
MIT License, Copyright (c) 2026 Qiyue Chen. The full license text is in
[`third_party/alphadefect/LICENSE`](third_party/alphadefect/LICENSE).

## Source files

The files below were copied unchanged from AlphaDefect at commit
`51b6ccb` ("game-v0.111.0: discard the whole episode on an engine error") into
`third_party/alphadefect/`, keeping their original paths. `third_party/alphadefect/SHA256SUMS`
records their checksums at that commit. They are kept as a reference and are not imported.

| AlphaDefect file | Adapted into |
|---|---|
| `python/sts2rl/features.py` | `alphaarena/model/batch.py` (ragged batching, grouped attention padding) |
| `python/sts2rl/model.py` | `alphaarena/model/net.py`, `alphaarena/model/checkpoint.py` (policy/value net, zero-init of new names) |
| `python/sts2rl/train.py` | `alphaarena/train/learner.py` (PPO, GAE, staleness limit, EMA, guarded steps) |
| `python/sts2rl/actor.py` | `alphaarena/train/actor.py` (batched actors, discard episodes on engine error) |
| `python/sts2rl/bridge.py` | `alphaarena/train/bridge.py` (remote actors) |
| `python/sts2rl/evaluator.py`, `evaluate.py`, `greedy.py` | `alphaarena/eval/` (fixed-seed greedy evaluation, background evaluator) |
| `python/sts2rl/config.py` | `alphaarena/config.py` |
| `python/sts2rl/infer.py`, `replay.py`, `value_probe.py` | `alphaarena/loop/` (mistake report, replays) |
| `python/sts2env/protocol.py`, `sim_client.py`, `env.py` | `alphaarena/sim/` (frame protocol, out-of-process client) |
| `tools/sprt.py` | `alphaarena/eval/sprt.py` (paired SPRT) |
| `tools/eval_seeds.py`, `tools/deviation_report.py`, `tools/replay_text.py` | `alphaarena/eval/`, `alphaarena/loop/` |
| `LICENSE` | (license text) |

Files under `alphaarena/` that were adapted from these sources carry the MIT notice in their header.
