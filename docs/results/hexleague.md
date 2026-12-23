# Can Hextrade policies beat other learned players?

The [smaller CPU policies](hextrade-micro.md) beat tables of identical reference
bots. They had also met reference bots in training. This test asks whether a
model can replace the reference player at a table where **every opponent is a
different trained policy**.

## Schedule

A, B and C are the three 61,717-parameter checkpoints trained with seeds
2000, 2001 and 2002. R is the bundled reference bot. D is a new policy with
the same architecture and step budget. It trained from seed 3010 on a separate
stream of game seeds starting at 500000, using 70% current and 30% snapshot
opponents. A–C used 50% current, 30% snapshot and 20% reference. All policies
keep the game's configured public hints and training critic. The D run also
uses two learner threads. Differences cannot be attributed to a single training
change with only one independent challenger.

Every distinct choice of three or four players from these five plays **every
seat permutation**. That gives 60 three-seat lineups and 120 four-seat lineups
on each validation seed from 8000–8191. This fixes both absolute seats and
relative order in paired comparisons. With greedy EMA policies, these are
34,560 games but only 192 independent board draws assumed. None use reserved
test seeds. Different actions can still cause different draws later in a game.

For each model A, B or C, hold all other seats and the opening seed fixed.
Replace only that model with R or D. Average the measured seat's game score
over seat permutations, compatible opposing lineups and the three focal
models for each seed. Scores are win shares, with zero for a loss. In a game
among A, B and C the average across these three seats is exactly one third by
construction. The informative comparison is what a replacement gets in the
same seat.

The six paired contrasts use approximate Student intervals with a Bonferroni
adjustment for six comparisons at 95% family confidence. Each seed contributes
one average difference. The intervals describe this fixed roster over boards.
They do not quantify training uncertainty. No comparison uses fitted Elo or
pairwise credit for two players both losing to a third.

## Mixed-table results

The gain over the reference policy carried over to tables made entirely of
learned opponents. Against an independently trained policy, the advantage
was smaller and depended on which other players were present.

| Unchanged opponents | Replaced model | Its score | A–C score | Change in points | Adjusted interval |
|---|---|---:|---:|---:|---:|
| Two peers | R | 18.7% | 33.3% | +14.6 | +11.4 to +17.8 |
| One peer and D | R | 21.9% | 34.2% | +12.3 | +8.9 to +15.7 |
| Two peers and D | R | 15.2% | 25.3% | +10.1 | +7.8 to +12.5 |
| Two peers | D | 31.6% | 33.3% | +1.7 | −1.3 to +4.8 |
| One peer and R | D | 36.7% | 40.7% | +3.9 | +0.5 to +7.3 |
| Two peers and R | D | 27.4% | 28.9% | +1.6 | −0.6 to +3.7 |

When A, B, C and D sat together they scored 27.2%, 25.3%, 23.5% and
24.0% respectively. Replacing D with R gave A, B, C and R 28.8%, 29.6%,
28.3% and 13.2%. The advantage over R is useful evidence for playing this
game well, but ranking models only on tables of reference bots would miss
how competitive D is against trained opponents. All four networks share
the same architecture, action previews and reward design. Testing a different
policy family is still important.

## Direct checks against a separate opponent

D completed 10,901,359 decisions in 57,639 games with zero errors, skips or
truncations. All 225 update logs list only current or snapshot opponents.
It won 544/1,200 three-player games and 448/1,200 four-player games against
reference bots on validation seeds 5000–6199. Those scores are lower than the
three focal models' averages against reference on the same games. Facing D
instead of R is a tougher test for each focal model.

On a different panel, seeds 8400–9599, every opponent was a copy of D. Each
measured policy rotated through all seats equally.

| Measured player | Three-player wins | Four-player wins |
|---|---:|---:|
| R | 280 (23.3%) | 203 (16.9%) |
| A | 432 (36.0%) | 359 (29.9%) |
| B | 401 (33.4%) | 344 (28.7%) |
| C | 387 (32.3%) | 324 (27.0%) |

A–C averaged 33.9% and 28.5%. The [replica analysis](../audit.md#compare-independent-training-seeds)
estimated an advantage over R of 10.6 percentage points (6.2 to 14.9) and
11.6 points (8.2 to 15.0). These approximate 97.5% intervals account for three
training seeds and shared boards, adjusting for the two seat counts within
this follow-up. D is one fixed opponent. Direct replay verified all 12,000
games, 2,035,120 actions and 371,791 reference decisions through the same
simulator. This includes the two D-versus-reference panels.

## Can the same models beat a stronger scripted player?

The [scarcity challenge](../../games/hextrade/examples/scarcity.rs) changes
the reference bot in every opposing seat. This opponent values production of
a resource in inverse proportion to its supply on the board. The style
already existed in the game. We fixed the scarcity exponent at 1.0 and
kept the other settings unchanged. On the simulator's separate calibration
test, a single such bot against ordinary reference players scored 35.4%
at three seats and 28.5% at four across 8,192 games each. Those results
exceed equal shares of 33.3% and 25%. They do not establish a ranking in
every lineup.

With **all opposing seats** playing that style, the focal player rotated
evenly on 1,200 fresh validation boards per row, seeds 72000–73199.
The table shows outright wins. D remains a separate challenger.

| Players | Ordinary reference | A | B | C | D | A–C mean | A–C gain over reference, points |
|---|---:|---:|---:|---:|---:|---:|---:|
| 3 | 388 | 704 | 661 | 645 | 560 | 55.83% | +23.50 [17.66, 29.34] |
| 4 | 307 | 572 | 564 | 532 | 487 | 46.33% | +20.75 [16.75, 24.75] |

The paired intervals account for the three training seeds and shared
boards, adjusting for the two seat counts. Replay verified 1,784,260
actions in 12,000 games, including 1,350,794 scripted decisions. The
new opponents still share the reference bot's trading and goal selection
logic. D remains the tougher challenge for these particular policies.
To isolate the scripted change we replayed the same 1,200 boards with
ordinary opponents in every other seat. The A–C average moved from
54.97% to 55.83% at three seats, a change of +0.86 points [−3.04, 4.76].
At four seats the average went from 47.50% to 46.33%, a change of −1.17
points [−4.48, 2.15]. These intervals adjust for six follow-up comparisons,
the three focal groups R, A–C and D at each seat count. All six included
zero. Being stronger as a single replacement among ordinary opponents
did not yield a clearly harder table when every opponent used that style.

Finally we filled the other seats with copies of D on those same boards.
D against itself provides a control for the seat rotation. The measured
seat played each position equally often.

| Players | Reference vs D | A vs D | B vs D | C vs D | D vs D | A–C mean vs D |
|---|---:|---:|---:|---:|---:|---:|
| 3 | 294 | 451 | 423 | 383 | 387 | 34.92% |
| 4 | 200 | 301 | 322 | 292 | 302 | 25.42% |

The advantage over the reference player against D was +10.42 points
[3.54, 17.29] and +8.75 [5.68, 11.82], adjusted over the two seat
counts. Against D the models are close to equal shares of one third
and one quarter. Scores against scripted players would substantially
overstate their edge against learned opponents. The three tables together
cover 36,000 games and 5,687,664 replayed actions. These are 1,200 board
seeds reused across lineups.

Use the evaluation-only pipe server through the following script. The game
schema stays compatible with the archived weights. Both bot styles appear
as `reference` in the native JSON. The script checks that the measured seat
is seed modulo player count and replays with the generated configuration.
Do not override the seat or use this server for training or search.

## Reproduce

From the repository root after building AlphaArena, point A, B and C at
completed run directories from the [CPU recipe](hextrade-micro.md#reproduce-the-smaller-runs).
Use a new output path for D. To replay the mixed games with an existing D,
skip its training command.

```bash
A=runs/hex-replication/2000
B=runs/hex-replication/2001
C=runs/hex-replication/2002
D=runs/hex-replication/3010
bash benchmarks/hexleague/train.sh "$D"
python3 -m benchmarks.hexleague --peers "$A" "$B" "$C" --challenger "$D" \
  --start 8000 --boards 192 --out runs/hex-replication/mixed
bash benchmarks/hexleague/direct.sh "$A" "$B" "$C" "$D" runs/hex-replication/direct
python3 -m unittest benchmarks.hexleague.test_hexleague
```

Omit `--challenger` to start playing peer games while training D. Repeat with
the challenger to complete the same directory. Each native league call covers
a cyclic rotation group. Its receipt records input hashes, seed bounds and
output digests. Reuse requires unchanged inputs and results. The analyzer
checks each cyclic group for complete seed coverage, a consistent lineup
and valid terminal score vectors. The CSV ledger does not record each move.
Read `report.md` for the summary and `report.json` for per-model replacements and table scores.

To reproduce the scarcity calibration and evaluation with the same run paths, run the following commands.

```bash
HEXTRADE_GAMES=8192 HEXTRADE_ONLY=scarcity cargo test --locked --release -p aa-hextrade --lib room_above -- --ignored --nocapture
bash benchmarks/hexleague/scarcity.sh runs/hex-scarcity "$A" "$B" "$C" "$D"
bash benchmarks/hexleague/direct.sh "$A" "$B" "$C" "$D" runs/hex-scarcity/learned --common
```
