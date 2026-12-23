# A forced opening win in Relay Skirmish

A first-seat win rate near 99% prompted a check of both seating and rules. The same checkpoint
was dramatically weaker as the second player. Under standard scoring a player
can also **force a win within seven turns on 90% of layouts**, regardless of
the opponent. [Full search](skirmish-exact.md) subsequently proved wins on the remaining
240 layouts by the eighth turn. The [joint rule study](skirmish-search.md)
also checks whether the first mover retains that advantage on particular maps. All rule changes
described here are opt-in experiments.

## A reproducible exploit

With a clear path down column 1 or 3, dash two squares straight onto the relay.
Then brace on each of the next three turns. This earns four points by action 7.
Every legal response loses. There are five starting columns, four choices for
the wall pair, and 120 ways to choose three cover pairs from ten. Exactly 720
of the 2,400 layouts have this open lane.

For a concrete example use seed 0, standard rules and the tactical reference
opponent. Move from (3, 0) to (3, 2) and brace three times. The legal action
indices for both pilots, in order, are `1, 1, 4, 4, 4, 0, 7`. Seat zero wins
4–2 with both pilots at full health. The proof covers other replies too.

The [Rust tests](../../games/skirmish/src/tests.rs) enumerate those layouts
and branch on every legal reply to the script. They also search for *any*
forced win, including knockouts, within a fixed number of turns per pilot.
A candidate move must win against every reply, and a nonterminal position at
the deadline counts as unproven. Search caches positions only inside one
layout, scoring rule, attacker and deadline. The table counts layouts where
seat 0 has such a strategy. Seat 1 had none by these deadlines.

| Turns per pilot | Standard | No repeated brace points | Movement points only | Contested |
|---:|---:|---:|---:|---:|
| 4 | 720 | 0 | 0 | 0 |
| 5 | 1,680 | 0 | 0 | 0 |
| 6 | 1,680 | 0 | 0 | 0 |
| 7 | 2,160 | 0 | 0 | 180 |

A pilot gets at most 16 turns. Zero here cannot establish a draw under optimal
play. This search evaluates the implemented simulator rules and cannot verify
the implementation against an independent specification.

## How misleading was the near-perfect score?

One small network (training seed 8000, standard rules, update 144) won
1,014/1,024 from seat 0 against its identical copy. On seeds 50000–52047
it won 2,032/2,048. That second sample contained 834 distinct public setups.
I then selected one seed per possible board using identical initial frame
bytes, and evaluated each seat explicitly. These are scores with half a
point for a draw, across the entire layout set.

| Opponent | First seat | Second seat | Average across seats |
|---|---:|---:|---:|
| Same policy | 98.8% | 1.2% | 50.0% |
| Training seed 8001 | 99.7% | 8.8% | 54.3% |
| Training seed 8003 | 99.96% | 77.6% | 88.8% |
| Tactical bot | 95.4% | 27.4% | 61.4% |

Against itself the player won 2,370 games as seat 0, won 28 as seat 1 and drew
two. Reversing the measured seat reproduced every action and every score vector.
Against seed 8003 the first seat won 2,398 games and drew two. The full audit
replayed 179,209 actions in 19,200 evaluations. These layouts can also appear
during training. Exhausting the set measures performance within this game and
says little about transfer to new board generators.

## Four attempts at a fix

1. **Delay the first pilot on an open relay lane.** The tactical bot's seat-zero
   score moved from 68.8% to 40.0% on confirmation. The gap shrank but the
   forced win transferred intact to seat 1 on all 720 exposed layouts, regardless
   of seat 0's first move. Reject this intervention.
2. **Delay both pilots on open lanes.** This removed the opening dash. The reply
   bot's first seat went from 57.1% to 50.3%, while tactical screening showed
   no change. On every exposed layout seat 0 still had a forced capture by its
   fifth turn. Reject this intervention too.
3. **Keep defense, change scoring.** Under `fresh_brace` the pilot scores for
   bracing only if previously unbraced. The tactical bot's first seat went from
   71.3% to 58.8%. The reply bot moved from 58.2% to 43.6%, an inconclusive
   improvement in absolute gap. Greedy screening got worse. Giving points for
   movement alone also cleared the short forced wins but performed worse than
   `fresh_brace` in tactical screening.

4. **Let the opponent contest the relay.** Under `contested`, a repeated brace
   scores only if the other pilot is more than two squares away. The tactical
   bot went from 71.5% to 60.1% on confirmation. The reply bot crossed from
   57.5% to 45.9%, inconclusive on absolute gap. Greedy screening found no
   improvement. This was a follow-up prompted by the loss of relay captures
   after retraining with `fresh_brace`.

## After retraining

Each experiment used six paired training seeds, 8000 through 8005. Each rule
trained from scratch for at least 420,000 decisions. One model played both
seats with greedy EMA inference, under each rule. Each cell used the same
1,024 seeds per model within an experiment. Adjacent seeds repeat the board,
so the analysis grouped them into 512 blocks. Training used the greedy bot
in the configured opponent mix. The screening bots never chose moves during
model self-play.

The first three changes were selected in separate fixed-policy screens.
The fourth used a separate panel after inspecting the capture results.
Paired intervals allow for shared boards and variation across training seeds.
The comparisons are exploratory. Each uses two adjusted intervals for
direction and overshoot. No adjustment spans these successive design attempts.

| Change | First seat, original → retrained | Shared outcomes | Mean actions | Captures | Turn limit |
|---|---:|---:|---:|---:|---:|
| First pilot delay | 88.8% → 63.1% | 14.3% → 33.8% | 12.3 → 18.2 | 72.2% → 37.6% | 15.1% → 37.7% |
| Both pilots delayed | 88.0% → 76.0% | 14.4% → 20.9% | 12.3 → 15.7 | 70.8% → 51.8% | 15.3% → 26.7% |
| No repeated brace points | 88.7% → 64.7% | 14.0% → 36.6% | 12.3 → 23.7 | 70.1% → 0.07% | 14.9% → 59.6% |
| Contested | 88.8% → 61.4% | 14.6% → 52.4% | 12.2 → 23.9 | 71.7% → 2.1% | 15.2% → 59.4% |

The first-seat score includes half a point for a draw. Reaching the action
limit can still produce a win. The first delay, fresh brace and contested
experiments passed the paired test for a smaller absolute gap, while delaying
both was inconclusive. For contested, the estimated reduction in first-seat
score was 27.3 percentage points (adjusted interval 3.2 to 51.5). The
overshoot margin was positive too. This describes the mean over six training
seeds. It does not establish that a typical game is fair.

**Keep all four experimental.** Under fresh brace, only 4 of 6,144 games
ended in capture. The contested rule recovered some captures but increased
draws to over half of all matches. Under that rule a frozen original policy
still captured in 37.7% of games. Retraining drove the rate to 2.1%. A
designer inspecting only frozen play could miss that loss of objective play.
The next candidate should reward active control of a relay while preserving
an opponent's opportunity to interrupt a capture. Decide acceptable capture,
duration and draw ranges before selecting another candidate.

## Reproduce

```bash
uv run --locked aa build
cargo test --locked --release -p aa-skirmish --lib -- --include-ignored --nocapture
JOBS=2 bash benchmarks/rules/skirmish.sh runs/skirmish-replication
```

The [driver](../../benchmarks/rules/skirmish.sh) replays the four selected
screens and [retraining experiments](../rules.md#verify-the-change-after-learning).
It also plays the complete layout set against a copy and the tactical bot.
For the other two opponents use the standard checkpoints from training seeds
8001 and 8003 in place of the copy. During development the simulator schema
expanded as candidates were added. The driver uses the final schema. A repeat
of the original seat-zero policy against itself on the final simulator matched
all 2,400 action sequences.

The four retraining panels started at 28192, 34096, 44096 and 64096. None used
reserved test seeds. The 48 training runs totaled 20,233,235 decisions. Across
the four combinations of training and evaluation rules per experiment, replay
verified 1,667,634 actions in 98,304 games. The same six training seeds recur
across experiments, so the repeated controls do not provide 24 independent
training seeds. The [replay checks](../audit.md) validate legal actions and
terminal results through the same simulator. They do not prove optimal play.
