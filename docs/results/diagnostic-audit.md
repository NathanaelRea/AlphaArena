# Diagnostic audit

All nine length-six checkpoints from the [strength pilot](strength-pilot.md) won
512/512 games each under both greedy play and sampling on a fresh validation
panel. The recall result measures whether a policy can read one public action
from its history. It gives no evidence for persistent learned memory.

## What the player sees

The [Rust simulator](../../games/diagnostics/src/lib.rs) exposes the task, length,
turn, cue (including a blank value), whether the decision counts, and the legal
actions. It emits no running correctness count. In the three control configs
the objective is terminal success. The training commands disabled shaping,
lookahead, privileged critic inputs and teachers. The reference bot has the
original cue in simulator state and was excluded from the policy probes.

For recall the first forced action has type 2 or 3, corresponding to the visible
cue. All intervening waits have type 4. Opposite cues give identical raw frames,
legal menus and descriptions after the first turn. The [history encoder](../../src/alphaarena/features/history.mojo)
saves the chosen action type, age and two equality flags. The turn changes
every decision, so no past observation repeats. History at the final decision
contains the acknowledgement exactly when `length - 1 <= history.length` for
lengths above one. At length ten with a window of eight the only retained
actions are eight waits.

To test causality the [audit adapter](../../games/diagnostics/examples/flip_ack.rs)
swaps only action types 2 and 3. The visible opening cue, forced action index,
state transition, final legal moves and scoring remain unchanged. At length six
**all 512 answers flipped for each of the three checkpoints**, taking accuracy
from 100% to zero. At length ten no answers flipped. The observed behavior
follows the acknowledgement while it remains in the window.

## Evaluation on new boards

Seeds 56576–57087 were outside the original validation pool (0–511), reserved
test seeds (90000–92047) and training streams (100000 and up). The same 512
seeds were used for every condition. They contain 263 left cues and 249 right
cues, and all 64 six-cue sequences. Each cell below gives greedy wins per
checkpoint. Identical counts are shown once.

| Training task | Training length | History | Length 6 | 9 | 10 | 17 | 18 |
|---|---:|---:|---:|---:|---:|---:|---:|
| Delay | 6 | Off | 512 | 512 | 512 | 512 | 512 |
| Chain | 6 | Off | 512 | 512 | 512 | 512 | 512 |
| Recall | 6 | 8 | 512 | 512 | 249 | 249 | 249 |
| Recall | 10 | 8 | — | — | 263/249/249 | 263/249/249 | 263/249/249 |
| Recall | 10 | 16 | — | — | 512 | 512 | 249 |

The last two rows use the [memory experiment](../diagnostics.md#can-the-optimizer-repair-the-recall-failure)
confirmation checkpoints. At length ten, shortening the 16-action window to
eight at evaluation gave 249 wins on each replica. Expanding the eight-action
control to 16 at evaluation left it at 263/249/249. Retraining with the longer
window mattered. An inference-only change also affects age normalization.

The three original model seeds (2000–2002) share the same starting simulator
seed. New validation seeds test fresh draws, but this small task reuses the same
cue semantics. A length-six chain has just 64 possible sequences. Generalizing
the visible cue rule to length 18 does not demonstrate recovery from sparse
rewards when learning **from scratch** at length 18. The delay task likewise
requires a single visible cue match. For a harder test, train from scratch at
several lengths, and introduce multiple competing past cues with a later query.

## Reproduce

First build AlphaArena and produce the [three-seed controls](strength-pilot.md)
and [length-ten optimizer runs](../diagnostics.md#can-the-optimizer-repair-the-recall-failure).
Then run from the repository root. The example uses the debug build to keep the
counterfactual separate from the simulator loaded for ordinary evaluation.

```bash
cargo test --locked -p aa-diagnostics -- --nocapture
cargo build --locked -p aa-diagnostics --example flip_ack
python3 games/diagnostics/audit.py \
  runs/transfer/controls/work/transfer-*/ppo_default runs/recall-window
```

The [tests](../../games/diagnostics/tests/controls.rs) compare raw binary frames
after right and wrong choices, check recall cue visibility, verify cue coverage
and enumerate all length-six paths for 16 seeds. The [audit script](../../games/diagnostics/audit.py)
uses final checkpoints, validates all evaluation seed IDs and counts paired
answer changes by taking the symmetric difference of the winning seed sets.
Only recall's last action determines its win, so this recovers every changed
binary answer.
