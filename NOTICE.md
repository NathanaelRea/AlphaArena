# Notice

AlphaArena adapts code from **AlphaDefect** (https://github.com/hmty-CHEN/AlphaDefect-Public),
MIT License, Copyright (c) 2026 Qiyue Chen. The full license text is in
[`third_party/alphadefect/LICENSE`](third_party/alphadefect/LICENSE).

## Source files

The AlphaDefect files below were copied unchanged at commit `51b6ccb` ("game-v0.111.0: discard the whole
episode on an engine error") into `third_party/alphadefect/`, keeping their original paths.
`third_party/alphadefect/SHA256SUMS` records their checksums at that commit. They are kept as a reference
and are not imported.

### Adapted into AlphaArena

Code from these files was adapted, generalized from Slay the Spire 2 to any game described by a schema.
Each AlphaArena file listed here starts with the line
`# Adapted from AlphaDefect (https://github.com/hmty-CHEN/AlphaDefect-Public, MIT, (c) 2026 Qiyue Chen), <file> at 51b6ccb.`

| AlphaDefect file (`third_party/alphadefect/`) | AlphaArena file (`src/alphaarena/`) | What was adapted |
|---|---|---|
| `python/sts2rl/features.py` | `model/batch.py` | ragged batching without padding to the longest step; attention padded only within length groups |
| `python/sts2rl/model.py` | `model/net.py` | policy/value network over entity tokens: transformer encoder, per-candidate action scoring, privileged inputs for the value only |
| `python/sts2rl/model.py` | `model/checkpoint.py` | loading weights into a network whose inputs changed, with zero weights for new vocabulary (`zero_new_vocab`, generalized to every named input) |
| `python/sts2rl/train.py` | `train/learner.py` | PPO update: clipped ratios against the behaviour policy, staleness limit, EMA of the weights, guarded (skipped) non-finite steps with fused Adam |
| `python/sts2rl/train.py` | `train/rollout.py` | GAE (`gae`), with bootstrapping at cut segments |
| `python/sts2rl/actor.py` | `train/actor.py` | batched actor processes, weights polled from a file, whole games discarded on an engine error |
| `python/sts2rl/bridge.py` | `train/bridge.py` | remote actors over TCP: authenticated connection, trajectories and weights as JSON plus raw arrays, never pickle |
| `python/sts2rl/evaluator.py` | `eval/background.py` | background evaluator: separate low-priority process, scores newly published weights |
| `python/sts2env/protocol.py` | `frames.py` | binary frames read as zero-copy `np.frombuffer` views |
| `tools/sprt.py` | `eval/sprt.py` | paired sequential probability ratio test (generalized from wins to scores) |
| `LICENSE` | | the license text |

### Kept for reference only

No code from these files is in AlphaArena; they informed its design (what to evaluate, report and log)
and are kept next to the others:

`python/sts2rl/config.py`, `python/sts2rl/evaluate.py`, `python/sts2rl/greedy.py`, `python/sts2rl/infer.py`,
`python/sts2rl/replay.py`, `python/sts2rl/value_probe.py`, `python/sts2env/env.py`,
`python/sts2env/sim_client.py`, `tools/eval_seeds.py`, `tools/deviation_report.py`, `tools/replay_text.py`.
