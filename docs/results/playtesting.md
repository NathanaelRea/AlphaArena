# Automated playtesting pilots

These are development experiments from December 22, 2026. See [the guide](../automated-playtesting.md)
for the procedures and artifact names. No reserved test seeds or human ratings were used. All native
training runs used the shipped game rewards unless stated otherwise.

## Does a temporary rescue help in Deckbuilder?

I trained a new micro policy with seed 3001 for 2,048,744 decisions. It used the public
game features, the privileged critic during training, stock shaping and no exact lookahead.
It reached version 228. This is a separate player from the [earlier audit](deckbuilder-audit.md).

```sh
./alphaarena train configs/deckbuilder.toml --run-dir runs/deck-3001 \
  --set seeds.train_start=2000000 --set train.seed=3001 --set train.device=cpu \
  --set train.actor_device=cpu --set train.learner_threads=2 --set train.actor_threads=1 \
  --set train.n_actors=1 --set train.envs_per_actor=64 --set train.steps_per_update=4096 \
  --set train.minibatch=1024 --set train.lr=0.001 --set train.ema_decay=0.95 \
  --set eval.background=false --set train.total_env_steps=2048000 \
  --set train.time_limit_minutes=25 --set model.d_model=32 --set model.n_layers=1 \
  --set model.n_heads=2 --set model.head_hidden=64
player=runs/deck-3001/checkpoints/latest.aa
uv run python -m benchmarks.audit.branches configs/deckbuilder.toml --player "$player" \
  --out runs/deck-final --start 60000 --games 1000 --test-games 5000 --deck 2 3 4 5
```

The temporary trigger counts turns since aggregate enemy HP last fell in the current fight.
The reference takes over once, then returns control at the end of combat. On seeds 60000–60999,
thresholds 2, 3, 4 and 5 won 973, 978, 977 and 980 games respectively. Freeze five turns.
The permanent control hands off at turn 10 for the rest of the game. Test all three arms on
61000–65999. These openings are disjoint from threshold selection. The first 1,000 were also
used in a smaller pilot, so the expanded test is not an independent replication of that pilot.

| Policy | Triggered | Wins / 5000 | Gained | Sacrificed | Turn-limit losses | Evaluator cutoffs | Mean decisions |
|---|---:|---:|---:|---:|---:|---:|---:|
| Unchanged | — | 4921 | — | — | 0 | 1 | 142.9556 |
| One fight | 22 | 4915 | 0 | 6 | 0 | 1 | 142.9454 |
| Permanent | 1090 | 4628 | 8 | 301 | 0 | 1 | 139.8148 |

Mean length includes all games, charging 2,000 decisions for a cutoff. A terminal loss with
positive remaining HP counts as a turn-limit loss. The six sacrificed openings were 62672,
62898, 63033, 64252, 65281 and 65954. Neither handoff improved this policy.

### A reproducible cutoff

The [saved branch](../../benchmarks/audit/fixtures/recall-cutoff.json) includes both action lists
and the public frame at the decision. Replay it without training or downloading any weights.

```sh
uv run python -m benchmarks.audit.reproduce benchmarks/audit/fixtures/recall-cutoff.json configs/deckbuilder.toml
```

The following commands regenerate the experiment with the original checkpoint. Its SHA-256 was
`87a691290bc7684f4081a1d9d292b0daae9e9923126be9feb86d74211202fe79`.
Training again may produce different weights.

```sh
uv run python -m benchmarks.audit.branches configs/deckbuilder.toml --player "$player" \
  --out runs/recall-repro --start 63187 --games 1 --step 124 --action 0
uv run python -m benchmarks.audit.reproduce runs/recall-repro/traces.json configs/deckbuilder.toml
./alphaarena eval configs/deckbuilder.toml --player "$player" \
  --seeds runs/deck-final/held-out-seeds.json --set settings.eval.exhaust_recall=1 \
  --json runs/recall-repro/exhaust.json --record-actions
```

On opening 63187 the player repeatedly recovered Recall. No turn elapsed during the loop,
so neither handoff triggered in time. Ending the turn at decision 124 (zero-based) instead
of playing Recall resulted in a win at 133 decisions. This is a hindsight diagnosis.

Making upgraded Recall leave combat after use ended this opening in 139 decisions with a win.
Across the same 5,000 openings this change removed the only cutoff, gained one win and sacrificed
three, for 4,919 wins and 142.4418 mean decisions. The rule was suggested by the observed failure.
This is exploratory evidence on the original panel.

### Retraining under both rules

```sh
uv run python -m benchmarks.trials.recall --out runs/recall-initial --seeds 3041 3042 --start 69000
uv run python -m benchmarks.trials.recall --out runs/recall-replication
```

Each arm trains from scratch with the micro recipe, matched training streams and at least
2,048,000 decisions. Batch completion can exceed the target. The first two seed pairs were
evaluated on 69000–70999. After inspecting them, I fixed a second study on six new training
seeds and 71000–72999. Report the second study separately to avoid treating the two looks as
one preplanned test. Early stops, failed runs and near-zero scores must stay visible.

| Study | Training seed | Stock wins / 2000 | One-use wins / 2000 | Stock cutoffs | One-use cutoffs |
|---|---:|---:|---:|---:|---:|
| Initial | 3041 | 1192 | 1832 | 3 | 0 |
| Initial | 3042 | 1977 | 1954 | 0 | 0 |
| Replication | 3043 | 1889 | 1878 | 0 | 0 |
| Replication | 3044 | 0 | 3 | 0 | 0 |
| Replication | 3045 | 0 | 1947 | 0 | 0 |
| Replication | 3046 | 1951 | 1930 | 0 | 0 |
| Replication | 3047 | 1881 | 1418 | 0 | 0 |
| Replication | 3048 | 1960 | 1950 | 0 | 0 |

The replication gained 2,157 wins and sacrificed 712 across the six pairs. **The effect is
inconclusive.** Mean score rose by 0.120 (95% interval −0.328 to +0.569), driven by a single
zero-win stock run at seed 3045. Four pairs lost wins. Neither arm reached an evaluator cutoff
in the replication, so it offers little evidence on recurrence of the specific loop. All sixteen
training runs completed. Summed training and evaluation job times were 965 and 3,222 seconds
for the two studies, using up to four concurrent jobs. Do not adopt the patch from this evidence.

## Controls on the experimental games

```sh
uv run python -m benchmarks.trials.baselines --out runs/lab-controls --games 256
uv run python -m benchmarks.defects --replicas 10 --out runs/paired-defects.json
```

These are mean scores for one policy playing every seat on 256 matched validation openings per
difficulty with random players in the other seats. Council investigators share a point. Dungeon
uses team wins. Other multiplayer scores include ties. The table describes each pilot's measured
scores. None of these games has undergone a human enjoyment study.

| Game | Random, level 1 | Reference, level 1 | Random, level 3 | Reference, level 3 |
|---|---:|---:|---:|---:|
| Arena | 45.1% | 94.3% | 48.4% | 88.8% |
| Auction | 49.6% | 65.9% | 50.8% | 89.9% |
| Council | 33.6% | 41.1% | 33.6% | 38.1% |
| Dice | 0.0% | 66.0% | 0.0% | 1.2% |
| Draft | 48.5% | 90.2% | 49.9% | 69.0% |
| Dungeon | 23.7% | 52.7% | 2.4% | 11.8% |
| Expedition | 16.0% | 96.5% | 0.0% | 22.3% |
| Supply | 21.5% | 96.9% | 14.1% | 83.6% |
| Territory | 51.3% | 85.5% | 50.8% | 91.8% |
| Workers | 50.9% | 97.2% | 51.4% | 94.0% |

Every adapter also passed 256 games of the simulator checks. Difficulty sometimes expands
the action menu or changes market prices, so it need not lower scores monotonically. In particular,
the level 3 dice target defeated the heuristic on 253 of 256 openings.

The synthetic benchmark located all 80 planted faults, reproduced every diagnosis and made
zero alerts on the 80 controls. Each repair used the corresponding known inverse and cleared
the alert on both frozen and newly fitted toy policies. The first pass took 368,609 oracle calls.
With replay and repair it took 1,105,750. These are finite, deliberately constructed cases. The
results cannot estimate recall or repair rates on real adapters.

## Agent experiments

These short studies check the experimental machinery. They do not establish superiority of
any architecture or training method.

- **End-to-end auction.** The five-minute example finished in 191 charged seconds. The selected
  network scored 0.453 on 32 audit games against the reference. Eight first-choice branches
  turned two losses and a tie into wins. These eight examples are insufficient to recommend
  a change in bidding policy. All 16 continuations replayed. Six rule proposals produced five
  candidates for three paired retraining seeds each, including a retrained challenger under
  each rule. No change survived all checks.
- **Rule screening.** A two-minute dice run with 24 games per split, a 0.6 score target and
  four candidate changes selected a refund of 1 for confirmation. Across three adapted pairs the
  score change was −0.014 (95% interval −0.074 to +0.046). Building became newly concentrated.
  The proposal failed the screen.
- **Population.** The first Hextrade run spent 70 seconds training before interruption. Each update
  collected around 15,000 steps despite a 2,048 target because it finished batches of 32 full games.
  The second pilot used four environments, one update per agent and one population round. Two
  three-seat replicas played six shared boards and 720 mixed-table games. Selected players scored
  0.583 against independent neural players (board SE 0.125, training-seed SE 0.111) and zero against
  reference bots. The initial generalists scored 0.523 and zero. Neither comparison was conclusive.
- **Curriculum.** In three matched pairs of 12 updates each, measured experience was within the
  10% tolerance. On 32 openings, staged minus direct score was 0.000 on stock Deckbuilder and
  −0.021 on the unfamiliar-card condition. Both panels were too small for a reliable verdict.
- **Search.** On Pushbox, two seeds with one round at 16,384 charged steps, 20 candidate games
  and 96 requested queries yielded five and two correction labels. Confirmation scores on 16 fresh
  boards were 0 for the hybrid and 0.0625 for each PPO control. Both intervals included zero.
- **Sizing.** The auction smoke test used two replicas, four games, 256 steps or 0.15 seconds
  and a deliberately permissive quality threshold of zero. Both modes selected 19,717 parameters.
  A GPU numeric check on a Radeon RX 9070 XT gave maximum output error 3.73×10⁻⁸ and gradient
  error 1.20×10⁻⁷. CPU pilots were fastest on that tiny workload.
- **Inference.** Serial and concurrent training of two dice policies produced identical weights.
  Parallel training took 0.130 seconds versus 0.109 serially on this short run.
  The trained policies produced identical per-board scores in sequential
  and batched evaluation across 128 games. The batched path served 1,280 positions in 40 calls.
  On 256 fixed requests the mixed path preserved all greedy moves with maximum probability
  error 0.000657. Its paired live scores agreed with float32.
- **Memory.** After 64 imitation games and four epochs, the Dirichlet bid model's Brier score
  against a persistent maximum bidder fell from 0.465 with resets to 0.018 with memory across
  48 games. The learned predictor scored 0.388 and 0.417 respectively. This measures prediction
  accuracy against one style of bidder.
- **Transfer.** Five initializations used 80 source episodes each from dice, dungeon and draft,
  then eight identical target episodes per pair. On 96 expedition boards all five pretrained
  agents scored below their freshly initialized counterparts. Mean difference was −0.254
  (97.5% interval −0.679 to +0.170). After familiarization and a shift to difficulty 3 the
  difference was +0.019 (−0.056 to +0.094). Source dice performance fell by 0.035 and 0.079
  respectively. These estimates include considerable seed uncertainty.
- **Held-out procedure.** After freezing the procedure, three native agents trained on the
  internal supply adapter for 16,704 actual steps each. Scores on 96 validation boards were
  0.135, 0.563 and 0.115. All completed, taking 1.94 charged seconds together. The adapter was
  developed in the same project. Independent blind generalization remains unmeasured.
