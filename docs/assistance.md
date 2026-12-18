# Assistance groups and PPO recipe options

A player's strength depends on what it was given besides the raw public observation. AlphaArena
keeps each kind of help in its own group, switches each one independently, and records them in
checkpoint metadata so a report can tell playing strength apart from assistance. This page covers
the public contract for issues #13 and #14. [config.md](config.md) has the key-by-key reference.

## Groups

| Group | What it is | Switch | Seen by |
|---|---|---|---|
| `observation` | The simulator's own non-privileged fields | `model.fields."<type>.<field>".drop = true` | policy and value |
| `hints` | Derived fields: game `hint_group` tags and generic lookahead (`la_*`) | `hints.disable_groups = [...]`, `hints.lookahead.enabled` | policy and value |
| `history` | Native bounded per-seat public history (`aa_history`, `aa_repeats`) | `history.enabled`, or `"public_history"` in `hints.disable_groups` | policy and value |
| `critic` | The schema's privileged fields | `model.privileged_critic = false` | value only |
| `shaping` | Reward terms beyond the outcome, and `reward.win_only` | `reward.shaping`, `reward.win_only` | training only |
| `teacher` | Supervised pretraining or an active imitation loss | `distill.pretrain_epochs`, `distill.weight`, `distill.weight_final` | training only |
| `search` | Inference-time planning | `--player rollout`, `beam` or `mcts` with `[plan]` limits | evaluation only |
| `inference` | Logit adjustments at play time: `eval.repeat_penalty` | `eval.repeat_penalty` | evaluation only |
| `environment` | Simulator settings such as Solitaire's proof-based `dead_position_detection` | `settings.train`, `settings.eval` | the game itself |

Proof-based termination is a simulator setting in `environment`. It ends lost games early and never
changes the policy's choices. A repeat penalty is in `inference` and changes which action the policy
picks. The two are reported separately and switched separately.

Training writes `assistance` (the groups above for the run's config) and `recipe` (below) into every
checkpoint's metadata. `alphaarena eval` compares the checkpoint's training config with the eval config and
reports each difference in `assistance_mismatches`. Differences in observation, hints, history or critic
inputs are flagged. A setting is flagged when eval uses a value that training never sampled.
Evaluating a subset of the sampled training values, such as `draw = 3` after training on `[1, 3]`, is not
flagged. A nonzero `eval.repeat_penalty` that training did not use is flagged as inference-only.

In Mojo, `alphaarena.features` exposes `assistance_manifest(cfg, schema)`,
`assistance_mismatches(train_cfg, eval_cfg, schema)` and `recipe_manifest(cfg, control)`.

## Native public history

With `history.enabled = true`, each seat keeps its last `history.length` decisions (default 8, at most 64).
Each record holds:

- the **public key** of the observation the seat acted on, a 64-bit hash of `to_play`, every entity's
  id and non-privileged fields, and every legal action's type, id, slots and simulator action fields;
- a fingerprint of the action taken.

Privileged values never enter the key, so two frames that differ only in hidden state have the same key.
The model sees the window as the entity type `aa_history`, placed after the simulator's types. It holds one
row per record, newest first, with these fields: `age` (1 = last decision), `action_type`, `same_key` (the
record was made at the observation the seat sees now) and `revisit` (its observation was already in the
window). Each legal action also gets `aa_repeats`: the number of times this seat took that action from the
current public key within the window. With lookahead on, the order of action fields is simulator,
`la_*`, then `aa_repeats`.

History belongs to one game. Training resets it in `Game.start`. Evaluation resets it whenever
`Sim.generation(env)` changes, which happens on every reset. A `GameHistory` is a plain value: copy it when you
snapshot the simulator and assign it back when you restore. `Player.history.snapshot(env)` and
`restore(env, h)` do this for evaluation players. Code that feeds simulator frames to a model should
call `Player.inputs(sim, env, frame)`, which applies hints and history, instead of `add_hints` alone.

This is separate from game-provided memory, such as Solitaire's `memory` setting and its `history`
hint group.

## PPO recipe options

| Key | Values | Effect |
|---|---|---|
| `train.gamma`, `train.gae_lambda` | | Discount and GAE trace, per decision of the seat |
| `train.segment_steps` | `0` = none | Resets the GAE trace every N decisions, keeping the next value for TD (cut bootstrapping) |
| `train.total_updates` | | Training length |
| `train.entropy_coef`, `entropy_coef_final`, `entropy_decay_start`, `entropy_decay_end` | | Entropy bonus and its decay window |
| `train.entropy_schedule` | `linear`, `cosine`, `exponential` | Shape of the decay |
| `train.truncation` | `discard`, `bootstrap` | Treatment of games cut at `train.max_game_steps` |
| `reward.win_only` | bool | Outcome reward `win` only for score ≥ 1, otherwise `loss` |
| `reward.shaping` `kind = "potential"` | alias of `delta` | γ·Φ(s′) − Φ(s) with Φ(end) = 0 |

Evaluation scores always use the game's own outcome, whatever the reward recipe. A recipe that changes
episode length, such as proof termination or truncation, is compared on the same deals with the same
eval `max_steps`. Training metrics report `episode_steps_mean`, `bootstrapped` (games kept by bootstrap),
`bootstrapped_trajectories`, `truncated` (cut and discarded) and `segments`.

`recipe_manifest` lists every knob above, plus `history.*`, `model.privileged_critic`, `hints.disable_groups`
and `settings.train`, with its value, its control value and `changed`. It also lists the `changed` and
`unchanged` keys. Training uses the config file itself as the control, so only `--set` overrides count as
changes and the report can show the controls that were held fixed.

## Isolated arms

Vary one factor at a time against the same starting checkpoint, seeds and budget before testing combinations.
`games/solitaire/tools/ablate.sh CHECKPOINT DIR ARM` runs one controlled continuation. Its arms
include isolated equivalents of the earlier Solitaire experiments:

| Arm | Overrides | Compare against |
|---|---|---|
| `control` | none | — |
| `native` | `history.enabled=true` | `control` |
| `history` | game memory: `settings.*.memory=1`, `hints.disable_groups=["stock_access"]` | `control` |
| `stock` | `hints.disable_groups=["history"]` | `control` |
| `critic` | `model.privileged_critic=false` | `control` |
| `entropy` | linear 0.02 → 0.005 over the run | `control` |
| `cosine` | the same with `train.entropy_schedule=cosine` | `entropy` |
| `segment` | `train.segment_steps=64 train.gae_lambda=0.99` | `control` |
| `win` | `train.gamma=1 reward.shaping=[]` | `control` |
| `winonly` | `win` plus `reward.win_only=true` | `win` |
| `proof` | `win` plus `settings.train.dead_position_detection=1` | `win` |
| `potential` | `win` with `{field="table.face_down", weight=-0.005, kind="delta"}` | `win` |
| `cut` | `train.max_game_steps=200` | `control` |
| `bootstrap` | `cut` plus `train.truncation=bootstrap` | `cut` |

The same overrides work with any config through `--set`, for example:

```bash
uv run alphaarena train configs/toy_mp.toml --run-dir runs/native --set history.enabled=true
uv run alphaarena eval configs/toy_mp.toml --player runs/native --set history.enabled=true --seeds 300
uv run alphaarena train configs/toy.toml --run-dir runs/boot \
  --set train.max_game_steps=20 --set train.truncation=bootstrap
uv run alphaarena train configs/solitaire.toml --run-dir runs/sparse \
  --set train.gamma=1 --set 'reward.shaping=[]' --set reward.win_only=true \
  --set 'hints.disable_groups=["stock_access","history","public_history"]'
```

The checkpoint's `recipe.changed` and `assistance` fields show what each arm changed. The eval summary's
`assistance_mismatches` should be empty unless the comparison is meant to test a train/eval difference.

## Tests

`tests/assistance.mojo` checks the following on the toy simulators:

- policy logits do not change when privileged values change, and the critic still sees those values;
- public keys change when public values change;
- the window is bounded, newest first, with correct repeat counts;
- history resets at game boundaries, can be restored from a copy and is deterministic for each seed;
- each ablation changes only its own manifest group;
- train/eval mismatches are flagged.

`tests/ppo_recipes.mojo` covers win-only and sparse rewards, the potential alias, cut and segment
bootstrapping, the entropy schedules, config validation, recipe manifests, and kept versus discarded
cut games in toy actor collection. `tests/cli.sh` trains and evaluates the toy game with history, bootstrap
truncation and a cosine schedule.
