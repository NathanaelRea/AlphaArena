# Notice

AlphaArena adapts code from **AlphaDefect** (https://github.com/hmty-CHEN/AlphaDefect-Public),
MIT License, Copyright (c) 2026 Qiyue Chen. The license text, with that copyright notice, is in
[`LICENSE`](LICENSE).

## Optional STS2 simulator

[`games/sts2`](games/sts2) contains the Rust simulator adapted from
[AlphaDefect](https://github.com/hmty-CHEN/AlphaDefect-Public/tree/51b6ccb/rust-engine).
Qiyue Chen's [MIT license](games/sts2/LICENSE) also covers the original comparison
helpers adapted in [normalization.py](benchmarks/sts2/normalization.py).
The engine includes code based on [Spire Mentor](https://github.com/tfriedel/spire-mentor/tree/8786e93b77a9762d475db80c725f2f0cb43ea00b),
MIT License, Copyright (c) 2025-2026 Thomas Friedel. See the [original license and exclusions](games/sts2/vendor/LICENSE)
and the [import record](games/sts2/UPSTREAM.md).

Slay the Spire 2 belongs to Mega Crit. The game, game-derived catalogs, exported
observation tables and player snapshots are external inputs. The repository
license does not extend to them.

## Source files

The AlphaDefect files below are named by their path in that repository at commit `51b6ccb`
("game-v0.111.0: discard the whole episode on an engine error"). They are not copied here; read them
upstream at that commit.

### Adapted into AlphaArena

Code from these files was adapted, generalized from Slay the Spire 2 to any game described by a schema.
Each AlphaArena file listed here starts with the line
`# Adapted from AlphaDefect (https://github.com/hmty-CHEN/AlphaDefect-Public, MIT, (c) 2026 Qiyue Chen), <file> at 51b6ccb.`

| AlphaDefect file (at `51b6ccb`) | AlphaArena file (`src/alphaarena/`) | What was adapted |
|---|---|---|
| `python/sts2rl/model.py` | `model/__init__.mojo` | policy/value network over entity tokens: transformer encoder, per-candidate action scoring, privileged inputs for the value only |
| `python/sts2rl/model.py` | `model/checkpoint.mojo` | loading weights into a network whose inputs changed, with zero weights for new vocabulary (`zero_new_vocab`, generalized to every named input) |
| `python/sts2rl/train.py` | `train/learner.mojo` | PPO update: clipped ratios against the behaviour policy, staleness limit, EMA of the weights, guarded (skipped) non-finite steps with Adam |
| `python/sts2rl/train.py` | `train/rollout.mojo` | GAE (`gae`), with bootstrapping at cut segments |
| `python/sts2rl/actor.py` | `train/actor.mojo` | actor processes, versioned weights loaded from a file, whole games discarded on an engine error |
| `python/sts2rl/bridge.py` | `train/bridge.mojo` | remote actors over TCP: authenticated connection, trajectories and weights as JSON plus raw arrays, never pickle |
| `python/sts2rl/evaluator.py` | `eval/background.mojo` | background evaluator: separate low-priority process, scores newly published weights |
| `python/sts2env/protocol.py` | `frames.mojo` | binary frame layout and decoding |
| `tools/sprt.py` | `eval/sprt.mojo` | paired sequential probability ratio test (generalized from wins to scores) |
| `LICENSE` | | the license text |

### Design references

No code from these files is in AlphaArena; they informed its design (what to evaluate, report and log):

`python/sts2rl/features.py`, `python/sts2rl/config.py`, `python/sts2rl/evaluate.py`, `python/sts2rl/greedy.py`, `python/sts2rl/infer.py`,
`python/sts2rl/replay.py`, `python/sts2rl/value_probe.py`, `python/sts2env/env.py`,
`python/sts2env/sim_client.py`, `tools/eval_seeds.py`, `tools/deviation_report.py`, `tools/replay_text.py`.

## Universal Paperclips

See the [game-specific notice](games/paperclips/NOTICE.md) for the credits and supplied sources of the headless benchmarking adaptation.
