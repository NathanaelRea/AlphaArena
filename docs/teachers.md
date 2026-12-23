# Teachers and distillation

A teacher labels game states for a student. AlphaArena can measure whether a teacher is worth its cost,
choose which states to label, and train the student with behavior cloning or with an imitation term
alongside PPO. The code is in `src/alphaarena/teacher/`. Config keys are in
[config.md](config.md#teacher-teacher-selection) under `[teacher]` and `[distill]`.

## Teacher contract

A teacher answers a query about one simulator state with a label:

| Part | Meaning |
|---|---|
| `action` | The chosen index in the frame's legal-action list, or `-1` when the teacher abstains |
| `policy` | Optional distribution over the same ragged legal-action list |
| `value` | Optional value for the acting seat |
| `observation` | `public` (the acting seat's observation) or `privileged` (hidden state) |
| `cost` | Seconds and simulator steps for the query. An abstention is still charged. |

Teacher specs:

| Spec | Observation | Notes |
|---|---|---|
| `reference` | `privileged` when the schema has privileged fields, otherwise `public` | One-hot label from the simulator's reference bot |
| `random` | `public` | Uniform distribution, useful as a weak control |
| `CHECKPOINT` or `RUN_DIR` | `privileged` with exact-snapshot lookahead, otherwise `public` | Uses the checkpoint's own `model`, `hints` and `history` settings. Softmax at `teacher.temperature`. |
| `rollout`, `beam` or `mcts` | `public` | Uses the [online planner](planning.md) and its visit distribution. Append `:random`, `:reference` or `:CHECKPOINT` to choose a continuation. Query costs include holdout simulations. |
| `planner` or `planner:N` | `public` | Draws `N` hidden worlds with `sample_hidden` and continues every legal action in each world. Requires `sample_hidden` and `snapshot_restore`. If every sample is declined, the planner abstains. It never searches the true hidden state. |
| `ensemble:A+B` | `privileged` if any member is | Mean of the members' distributions. Members can be `reference`, `random` or checkpoints. |
| `recorded:FILE` | — | Recorded demonstrations cannot answer new queries. Read and validate them with `teacher-check`. |

`teacher.information = "public"` declares that teachers must not observe hidden state. Privileged teachers
are then skipped, and demonstration files that contain privileged labels are rejected.

## Demonstration files

A demonstration file is JSON Lines. The first line is a header, and each later line is one decision.

Header fields:

- `format`: `"alphaarena-demonstrations"`
- `version`: `1`
- `game`
- `schema_hash`: hash of the simulator schema
- `input_hash`: hash of the model inputs after hints and history
- `channel`: `"public"`
- `split`: `"train"`
- `source`: `teacher` or `student`
- `teacher`: teacher provenance, including each checkpoint's assistance manifest
- `cost`: queries, seconds, play steps, teacher simulator steps and total steps
- For student-state data: `selection`, `label_budget`, `candidates`, `abstentions` and `disagreements`

Record fields:

| Field | Meaning |
|---|---|
| `seed`, `step`, `seat`, `players` | Training game, decision index and acting seat (`seat` equals `frame.to_play`) |
| `frame` | The student's input: the simulator frame plus enabled hints and history, with privileged fields set to zero |
| `target.action`, `target.action_key` | The chosen legal action and its identity (`type:id:slots`) |
| `target.policy` | Distribution over the frame's legal actions, or `null` for a hard label |
| `value` | Teacher value or `null` |
| `teacher`, `observation` | Which teacher answered and what it observed |
| `student_state`, `selection`, `weight` | Present for labels on the student's own states. `selection` holds the selection probability, and `weight` is `1 / probability`. |
| `cost` | Seconds and simulator steps for this label |

A record with `target.action = null` is a missing label. It is kept in the file and skipped during
training.

`read_dataset` (and `teacher-check`) rejects a file when any of these checks fails:

- The format version, game, simulator schema or model inputs differ from the current config.
- The split is not `train`, or the channel is not `public`.
- A frame fails schema validation, or the acting seat does not match.
- A privileged field is nonzero.
- A target is not a legal action, does not match its action key, or has a distribution that does not
  cover the legal actions, is negative or does not sum to one.
- A seed is below `seeds.train_start` (evaluation seeds) or inside the reserved test range.
- `teacher.information = "public"` and a record has a privileged label.

Demonstration games use training seeds starting at `seeds.train_start + 50000000`.

## Measuring a teacher (`teacher-rank`)

Each teacher plays the same validation seeds, seats and settings as the student, against the same
default opponent. The report includes the following measurements:

- **Full-game gain** is the teacher's score minus the student's score in each paired game, with a 95%
  interval.
- **Local disagreement outcomes** come from student games. When the teacher picks a different action
  from the student, both actions are played from the same snapshot, and the student continues each
  branch. The report gives the mean score difference with an interval. This needs `snapshot_restore`.
- **Cost** is reported as queries, milliseconds per query and simulator steps.

A teacher is skipped before its paired games finish for any of these reasons:

- It is privileged while `teacher.information = "public"`.
- It takes longer than `teacher.max_query_ms` per query.
- Its projected cost for `teacher.label_budget` labels exceeds `teacher.budget_seconds`.
- It cannot answer queries. A recorded teacher or a missing capability causes this.

The remaining teachers get one of these statuses:

| Status | Rule |
|---|---|
| `strong` | The interval for the gain lies above `teacher.min_gain`. |
| `uncertain` | The mean gain is above `teacher.min_gain`, but the interval includes it. |
| `weak` | The mean gain is at or below `teacher.min_gain`. |

The ranking sorts by status, then by the lower bound of the gain interval, then by cost.

The decision for the top-ranked teacher depends on its status:

| Top teacher's status | Decision |
|---|---|
| `strong` | `use` |
| `uncertain` | `try` (run a confirmation trial) |
| Any other status | `skip` |

Evaluation never writes demonstrations.

```bash
uv run alphaarena teacher-rank configs/toy.toml --student runs/toy --teacher reference \
    --teacher planner:4 --teacher runs/big --out runs/teachers --set teacher.games=200
```

The optimizer calls `alphaarena.teacher.advantage.teacher_trial(cfg, student, teachers, out_dir)`. It
writes `out_dir/teachers.json` and returns the same document. Charge `cost` against the budget.

## Choosing which states to label (`teacher-select`)

The student plays training games and samples its actions as it does in training. Each decision with two
or more legal actions is a candidate, and its score depends on the strategy:

| Strategy | Score |
|---|---|
| `uniform` | 1 |
| `uncertainty` | The student's policy entropy divided by log(legal actions) |
| `corrections` | Use the same entropy score as uncertainty and retain only labels that change the greedy action. Agreements consume the query budget. |
| `margin` | 1 minus the probability gap between the student's top two actions |
| `mistakes` | (disagreements + 1) / (queries + 2) for earlier labels with the same greedy action type, so recurring mistakes get more labels |
| `critical` | 1 when the game marks the decision with a public `critical` entity or action field. Games without that field skip this strategy. |

The games are then replayed in order. Candidate *i* is labeled with probability
`min(1, remaining_budget * score_i / remaining_score_mass)` until the budget is used. Every candidate,
labeled or not, goes to the selection log with its score and probability. Unlabeled candidates record an
abstention reason: `forced move`, `zero selection score`, `not sampled`, `budget exhausted` or
`teacher abstained` or `teacher agrees`. All strategies see the same student games and the same label budget.

```bash
uv run alphaarena teacher-select configs/toy.toml --student runs/toy --teacher reference \
    --strategies uniform,uncertainty,margin,mistakes,critical --budget 200 --out runs/select
uv run alphaarena teacher-collect configs/toy.toml --teacher reference --student runs/toy \
    --select margin --budget 200 --out runs/demos/margin.jsonl
```

## Training a student

**Behavior cloning** (`clone`) minimizes KL(teacher ‖ student) over legal actions for
`distill.pretrain_epochs` epochs. It writes a version-0 checkpoint after each epoch, so an interrupted
run resumes at the next epoch. `train --resume` continues the cloned run with PPO.

**Hybrid PPO** adds an imitation minibatch, sampled from `distill.data`, to every PPO minibatch before the
optimizer step. The weight decays linearly from `distill.weight` to `distill.weight_final` over
`distill.decay_updates`. The rules below keep it apart from plain PPO:

- Demonstrations never enter the PPO batch, so behavior log probabilities, advantages and clipping ratios
  are unchanged.
- The imitation sample depends only on `distill.seed`, the update, the epoch and the minibatch. It does
  not consume PPO's random stream, and a resumed run repeats it.
- At weight 0 the learner is bit-for-bit plain PPO.
- Metrics add `imitation_weight`, `loss_imitation`, `teacher_agreement` and `imitation_labels`.
- With `distill.targets = "hard"`, the loss uses the chosen action as a one-hot target and ignores the
  distribution.
- `distill.value_coef` adds a value loss on teacher values.

```bash
uv run alphaarena teacher-collect configs/toy.toml --teacher reference --games 200 --out runs/demos/ref.jsonl
uv run alphaarena teacher-check configs/toy.toml --data runs/demos/ref.jsonl
uv run alphaarena clone configs/toy.toml --data runs/demos/ref.jsonl --run-dir runs/clone --epochs 4
uv run alphaarena train configs/toy.toml --resume runs/clone --run-dir runs/hybrid \
    --set 'distill.data=["runs/demos/ref.jsonl"]' --set distill.weight=0.5 --set distill.decay_updates=50
```

## Equal-cost comparison (`distill-compare`)

All arms start from one checkpoint and get the same total budget. A fresh untrained model is used when
you pass no `--checkpoint`. Teacher generation counts toward each arm's budget.

| Arm | Spend |
|---|---|
| `ppo` | The whole budget on PPO |
| `clone` | `steps`: the whole budget on teacher-state demonstrations, then `distill.pretrain_epochs` epochs (4 when unset). `seconds`: `--share` of the budget on demonstrations, then epochs until the time runs out. |
| `hybrid` | `--share` of the budget (default 0.5) on teacher-state demonstrations, the rest on PPO with the imitation term. The term uses weight 1 when `distill.weight` is 0. |
| `selective` | `teacher.label_budget` labels on the student's own states from `teacher.candidate_games` games, chosen by `teacher.select`, then the rest on hybrid PPO |

`--unit steps` charges these simulator steps:

- demonstration play
- planner rollouts
- student passes
- PPO environment steps

Gradient computation is reported in seconds but not charged. `--unit seconds` charges wall time. PPO
stops at an update boundary, so spend matches to within about one update. `cost.total` reports the actual
spend.

Each final student is evaluated on validation seeds that no arm trained on. It plays greedily without a
teacher and is paired against the PPO arm (`vs_ppo`). The fraction of the student's evaluated decisions
that match the teacher (`teacher_agreement`) is reported separately and not charged. `state.json`
records finished arms, so the same command resumes the comparison.

```bash
uv run alphaarena distill-compare configs/toy.toml --teacher reference --budget 200000 --unit steps \
    --arms ppo,clone,hybrid,selective --out runs/distill
```

Tests: `tests/teacher.mojo` (unit) and `tests/teacher.sh` (CLI), both run by `uv run aa test`.
