# Learning diagnostics

These three single-player games share a native Rust simulator, a binary choice and an optimal
reference player. A trial lasts exactly `length` decisions (1–64, default 6), including forced
actions. Every reward arrives at the end. At length 1 all three tasks reduce to matching a
visible left/right cue, a control for basic action learning.

| Config suffix | How to win | Uniform random win rate | What gets harder |
|---|---|---|---|
| `recall` | Match the **first** cue on the last move. The first action acknowledges the cue and intervening waits are forced. | 1/2 | Retaining a past observation |
| `delay` | Match the cue on the **first** move. Later choices between two distractors do nothing. | 1/2 | Assigning terminal reward to an early choice |
| `chain` | Match a fresh cue at **every** step. No feedback until the end, even after an error. | `2^(-length)` | Finding a sequence that yields any reward |

The terminal scalars are `decisions` and `correct_fraction`. The latter counts only scored
moves and can reveal partial progress on chain. The configs use only the win as reward.

## Run a control

From the repository root with the engine built, use a fresh training directory per experiment.

```sh
cargo build --locked --release -p aa-diagnostics
cargo test --locked -p aa-diagnostics
for task in recall delay chain; do
    config="configs/diagnostic_$task.toml"
    run="runs/diagnostic-$task"
    ./alphaarena check "$config"
    ./alphaarena eval "$config" --player reference
    ./alphaarena train "$config" --run-dir "$run" --set train.learner_threads=2 --set train.actor_threads=1
    ./alphaarena eval "$config" --player "$run"
done
./alphaarena eval configs/diagnostic_recall.toml --player runs/diagnostic-recall --settings length=10
```

In a local CPU smoke run at 50 updates, all three direct policies won 512/512 validation
games at length 6. The same recall checkpoint won 267/512 at length 10. These are single-run
integration results. Repeat training with independent seeds before comparing recipes.

## Interpret a failure

* **Recall** uses AlphaArena's public action history. The two acknowledgements have distinct
  action types. With a history of 8 decisions, the acknowledgement is present through length 9.
  At length 10 or more, all final frames and retained actions are identical across cues, so
  a policy limited to those inputs can only guess. Disable history during both training and
  evaluation with `--set history.enabled=false` for the same negative control at length 6.
  The reference bot remembers the original cue regardless of history length.
* **Delay** leaves the probability of success under random play unchanged as the delay grows.
  Compare with length 1 using the same number of completed games to separate credit assignment
  from the effect of fewer episodes per update.
* **Chain** has only one winning action sequence per trial. At length 16 a random player
  averages one win per 65,536 games. Record positive episodes and step budgets before
  attributing a flat learning curve to model capacity.

Changing only evaluation length tests transfer. To test learning at a fixed difficulty,
override both `--set settings.train.length=12` and `--set settings.eval.length=12` during
training, then use `--settings length=12` for evaluation. Keep teachers, shaping and
lookahead off when measuring unaided learning. Reserve `--seeds test` for final scoring.

## Can the optimizer repair the recall failure?

Train at length ten, where the configured eight-action window drops the cue. The
[optimizer](optimizer.md) runs a control and compares disabling history with doubling
its length. Use separate selection and confirmation seeds and train every candidate
from scratch.

```bash
./alphaarena optimize configs/diagnostic_recall.toml --out runs/recall-window \
  --strategies memory --budget-hours .1 --updates 50 --games 192 --replicas 3 \
  --set settings.train.length=10 --set settings.eval.length=10 \
  --set train.learner_threads=2 --set train.actor_threads=1
cat runs/recall-window/decision.md
```

See the [strength pilot](results/strength-pilot.md) for the three-seed controls and
the effect of increasing the horizon at evaluation time.
