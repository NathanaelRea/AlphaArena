# General playtesting experiments, December 2026

These are validation experiments on the Mojo engine. Runs shared a machine. Training
times measure what happened under that load. No reserved test games were used.
The short runs used to check integration provide no evidence of competitive strength.
See the [playtesting guide](../playtesting.md) for the intended scope.

## Coverage

All 17 games completed the integration profile with the default recipe and both
greedy and sampled evaluation. Pushbox and Skirmish also completed the teacher
and search paths. This checks one training seed, a 256-decision target and 12
evaluation games per arm. Some random and reference intervals overlap at that
sample size. The two new games were evaluated separately from recipe selection.

```bash
python3 benchmarks/transfer/cli.py run --profile integration --recipes ppo_default \
  --tracks zero_knowledge,sampled --require-all --recover --out-dir runs/transfer/all17
python3 benchmarks/transfer/cli.py run --profile integration --recipes ppo_default \
  --games tic_tac_toe,pushbox,skirmish --tracks zero_knowledge,sampled,teacher,search \
  --require-all --recover --out-dir runs/transfer/added
```

## Can a broad search repair a known failure?

The first broad [solve](../solve.md) on ten-step recall dropped both memory
alternatives after one update. The exported control scored 57/96, random 59/96 and
the reference 96/96. A separate [memory-only pilot](strength-pilot.md) had already
established that doubling the history window was effective.

After giving both memory trials the full screen, the command in the solve guide
chose a 16-action history. The control, compact and light models all scored 58.3%
in screening. Increasing history to 16 scored 100% while retaining the control's
20,589 parameters. On the confirmation panel, the selected recipe scored 100%
versus 50% across three paired training seeds. The adjusted interval for the gain
was +45.1 to +54.9 percentage points. The preselected replica then solved 96/96
fresh audit games, tying reference play. Random solved 50/96. Repeating the
command with `--resume` returned the same checkpoint and score.

The second run used new seeds, a larger budget and a fixed 50-update target.
That prevents attributing the entire change in audit score to the screening fix.
The matched confirmation compares the history windows under the same conditions.

## Relay Skirmish

A five-minute CPU run stopped after 186 updates and 583,011 decisions. During
training, 10% of opponent draws used the greedy bot. The remaining draws used
the current policy or a snapshot. Each level below uses 128 games on the same
64 layouts with both seats played. Draws earn half a point. Each bot scores 50%
in paired self-play. The intervals cover layouts for one fixed player.

| Opponent | At update 10 | At update 186 | Final difference from 50%, 95% interval |
|---|---:|---:|---:|
| Greedy, one ply | 12.5% | 95.3% | +41.0 to +49.6 points |
| Reply, two plies | 6.2% | 53.1% | −7.7 to +13.9 points |
| Tactical, three plies | 4.7% | 6.2% | −47.9 to −39.6 points |

![Skirmish score improves against greedy play and stalls against tactical play](../images/skirmish-strength.svg)

On seeds 128–255, the same checkpoint scored 45.3% against reply and 99.6%
against random in a round robin. The results against reply are consistent with
a close matchup. The tactical opponent exposes a large remaining weakness.

```bash
./alphaarena train configs/skirmish.toml --run-dir runs/skirmish/control \
  --set train.learner_threads=2 --set train.actor_threads=1 \
  --set eval.background=false --set eval.games=64
python3 -m benchmarks.ladder skirmish --player runs/skirmish/control \
  --curve --points 4 --games 128 --out runs/skirmish/curve
python3 -m benchmarks.matchups configs/skirmish.toml \
  --players runs/skirmish/control reference random --seeds 128 --offset 128 \
  --out runs/skirmish/matchups
```

### Does a stronger training opponent fix the tactical weakness?

The next six runs used three paired training seeds and the same target of 580,000
environment decisions. They finished between 580,536 and 583,010 steps. The sole
training intervention changed the reference bot in 10% of the opponent draws.
Each final player faced every level on the same 256 validation games.

| Evaluation opponent | Greedy during training | Tactical during training | Change, percentage points |
|---|---:|---:|---:|
| Greedy | 88.5% | 86.3% | −2.1 |
| Reply | 55.4% | 57.9% | +2.5 |
| Tactical | 25.8% | 60.7% | +34.9 |

Tactical gains were +15.6, +52.7 and +36.3 points for training seeds 7101–7103.
The comparison accounts for 128 shared layout pairs per seed and all three opponent
levels. With only three training seeds the adjusted interval spans −47.2 to +117.0
points. These approximate intervals can extend beyond the possible score range.
All three comparisons remain inconclusive. Add training seeds before changing the
default. The tactical bot was directly represented in the new training mixture.
Measuring transfer to a new opponent needs a different held-out strategy.

```bash
for seed in 7101 7102 7103; do
  order="greedy tactical"
  if [ "$seed" = 7102 ]; then order="tactical greedy"; fi
  for bot in $order; do
    dir="runs/skirmish/sweep/$seed-$bot"
    ./alphaarena train configs/skirmish.toml --run-dir "$dir" \
      --set train.seed="$seed" --set train.learner_threads=2 --set train.actor_threads=1 \
      --set eval.background=false --set eval.games=64 --set train.time_limit_minutes=0 \
      --set train.total_updates=0 --set train.total_env_steps=580000 --set settings.train.bot="$bot"
    python3 -m benchmarks.ladder skirmish --player "$dir" --games 256 --out "$dir/ladder"
  done
done
python3 -m benchmarks.ladder.replicas \
  --pair runs/skirmish/sweep/7101-{greedy,tactical}/ladder \
  --pair runs/skirmish/sweep/7102-{greedy,tactical}/ladder \
  --pair runs/skirmish/sweep/7103-{greedy,tactical}/ladder --out runs/skirmish/sweep/summary
```

### Review a concrete loss

In a [mistake report](../improvement-loop.md) on 24 games against tactical, the
model won once. On seed 2, decision 0, it stepped from cell 3 to cell 8. The
reference preferred dashing straight to the relay at cell 13, scoring immediately.
This illustrates a choice to investigate. The local rollout cannot establish the
best move against all possible replies.

```bash
./alphaarena report configs/skirmish.toml --checkpoint runs/skirmish/control/checkpoints/latest.aa \
  --set settings.eval.bot=tactical --games 24 --top 5 --opponent reference \
  --follow 8 --rollouts 4 --out runs/skirmish/tactical-mistakes
```

### Could a rule change reduce the first-seat advantage?

In [paired rule tests](../rules.md), each policy played every seat on layouts from
seeds 256–511. With the learned policy, the standard rule gave seat zero 58.6%
on screening layouts. Starting the second pilot braced reduced this to 57.0%.
Starting the first pilot with one less HP overcorrected to 12.5%. Starting it
with less energy increased the advantage to 66.4%.

On the independent confirmation layouts, the frozen bracing candidate moved seat
zero's score from 69.5% to 65.6%. The paired change was −3.9 percentage points
with a 95% interval from −12.9 to +5.1. **Keep the existing rule on this evidence.**
Random play screened a different candidate that also failed confirmation. Under
the reply bot, standard play already won screening. Results depend on policy,
and none of these policies adapted to the changed rules.

```bash
for player in reference random runs/skirmish/control; do
  python3 -m benchmarks.rules configs/skirmish.toml --rule opening --base standard \
    --variants guard handicap slow --games 256 --offset 256 --player "$player" \
    --out "runs/skirmish/rules-$(basename "$player")"
done
```

The Skirmish checkpoint predates the addition of the opening option. The original
rules remain the default. The old checkpoint loaded under all four settings.

## Pushbox network size

```bash
python3 -m benchmarks.scaling configs/pushbox.toml --out runs/scale-push \
  --sizes micro,compact,light --seeds 11,12,13 --games 240 --steps 65536 --every 16
python3 -m benchmarks.scaling configs/pushbox.toml --out runs/scale-push-time \
  --sizes micro,compact,light --seeds 11,12,13 --games 240 --seconds 45 --every 16
```

At a target of 65,536 steps, three training seeds per size produced the following
mean win rates on 240 validation games per checkpoint. The random baseline solved
1.7%. Standard deviations describe variation across the three training runs.

| Preset | Parameters | Mean win rate | Standard deviation | Training time |
|---|---:|---:|---:|---:|
| Micro | 24,309 | 9.2% | 1.5 points | 16.8–17.9 s |
| Compact | 72,277 | 9.7% | 4.6 points | 39.0–46.2 s |
| Light | 127,061 | 8.1% | 2.5 points | 53.8–59.1 s |

The compact model's small lead is below the observed run-to-run variation.
Micro gained the most score per second at this budget. These rates alone
cannot predict the strongest network after convergence.

With a 45-second target under shared load, the same seeds produced mean scores
of 10.4% for Micro (126,578–141,927 steps), 9.3% for Compact (57,577–57,981)
and 4.9% for Light (40,179–42,207). Actual training lasted 45.1–47.0 seconds
because updates finish at batch boundaries. Sample standard deviations were
3.6, 2.8 and 1.0 points respectively. Micro is a reasonable first trial here.
The small difference between the two leading models needs more evidence.

## Does repeated search distillation help?

The [six-seed ablation](../iteration.md) used training seeds 4000–4005 and a new
validation range starting at 2000. Each seed used a shared warmup followed by
three rounds at 49,152 decisions or simulated steps per round. Each round spent
about one quarter of the hybrid budget generating demonstrations with rollout
search. All arms met the step matching checks. Final evaluation used the same
240 fresh puzzles per seed without search.

| Arm | Mean solved | Hybrid minus arm, percentage points | Adjusted 97.5% interval |
|---|---:|---:|---:|
| PPO, full budget | 40.4% | −25.8 | −53.1 to +1.4 |
| PPO, generation cost deducted | 30.2% | −15.6 | −35.1 to +3.9 |
| PPO with search demonstrations | 14.6% | — | — |

Both comparisons are inconclusive after accounting for the two tests and variation
across training seeds. Even the reduced control outscored the student on average.
That weakens the explanation that fewer PPO steps alone caused the poor result.
Keep plain PPO as the starting point. A future trial should first check whether
the planner reliably improves on the specific policy that generates the lessons.

## Chess against increasingly strong opponents

One CPU run with the shipped 128-wide, four-layer network reached 89 updates and
1,818,970 decisions in 1,212 seconds. It had zero simulator errors, skipped updates
or truncations. The training opponent mixture included 20% reference draws. The
reference had 100 nodes and played 50%, 75% or 90% random moves. Evaluation used
held-out openings, both colors for each of 48 seed pairs. Score gives draws half
credit. Percent random means the fraction of Stockfish moves replaced with random
legal actions.

| Opponent | Wins | Draws | Losses | Player score |
|---|---:|---:|---:|---:|
| Greedy | 27 | 55 | 14 | 56.8% |
| Stockfish 100 nodes, 90% random | 73 | 23 | 0 | 88.0% |
| Stockfish 100 nodes, 75% random | 71 | 22 | 3 | 85.4% |
| Stockfish 100 nodes, 50% random | 58 | 24 | 14 | 72.9% |
| Stockfish 100 nodes, 25% random | 20 | 28 | 48 | 35.4% |
| Stockfish 100 nodes, 0% random | 0 | 1 | 95 | 0.5% |
| Stockfish 1,000 nodes, 0% random | 0 | 1 | 95 | 0.5% |

Against both non-randomized engine settings the agent was decisively outplayed.
These are fixed node budgets on one checkpoint. The results give no Elo estimate.

```bash
./alphaarena train configs/chess.toml --run-dir runs/chess/pilot \
  --set train.time_limit_minutes=20 --set eval.games=32 --set eval.every=50 \
  --set train.learner_threads=3 --set train.actor_threads=1 \
  --set train.seed=2000 --set eval.background=false
python3 -m benchmarks.ladder chess --player runs/chess/pilot \
  --out runs/chess/ladder --games 96
```

## Longer Deckbuilder and Hextrade runs

The following commands used the shipped game settings and a one-hour target per
game. They ran concurrently with other jobs. Device choices were informed by the
[throughput measurements](gpu-training.md). These are standalone training pilots
with the configured training assistance. They are outside the zero-knowledge
transfer comparison.

```bash
./alphaarena train configs/deckbuilder.toml --run-dir runs/hour/deckbuilder \
  --set train.seed=2000 --set train.time_limit_minutes=60 --set eval.every=50 \
  --set eval.games=120 --set train.learner_threads=6 --set train.actor_threads=2
./alphaarena train configs/hextrade.toml --run-dir runs/hour/hextrade \
  --set train.seed=2000 --set train.time_limit_minutes=60 --set eval.every=50 \
  --set eval.games=120 --set train.device=gpu --set train.actor_device=gpu \
  --set train.learner_threads=2 --set train.actor_threads=1
for g in deckbuilder hextrade; do
  python3 -m benchmarks.ladder "$g" --player "runs/hour/$g" --games 480 \
    --out "runs/hour/$g-greedy"
  python3 -m benchmarks.ladder "$g" --player "runs/hour/$g" --games 480 \
    --sample --out "runs/hour/$g-sampled"
done
```

### Training progress

On 120 validation seeds, Deckbuilder's background evaluation on ascension zero
rose from 54 wins at update 50 to 115 at update 100. The [five-minute pilot](strength-pilot.md)
had won 15 on the same seeds. The pilot was a separate training run.

In three-player Hextrade, greedy play scored 0%, 3.3%, 9.2% and 30.0% at updates
0, 10, 15 and 27. Reference play scored 35.0% on these 120 seeds. Both other seats
always played the reference bot. This chart uses snapshots saved during training,
including two copies of the live checkpoint. To plot another run, use
`python3 -m benchmarks.ladder hextrade --curve --level 3p --games 120 --player runs/hour/hextrade --out runs/hour/curve`
on the available numbered checkpoints.

![Three-player Hextrade score through update 27 by time and experience](../images/hextrade-learning.svg)

### Final players against the reference bots

Each row counts wins on validation seeds 0–479 for each player separately.
The multiplayer baseline puts a reference bot in the measured seat with the
same opponents. The paired intervals compare greedy play with that baseline.
They measure deal variation for these checkpoints only. They are per-level
intervals with no correction across difficulty levels.

| Game and setting | Greedy | Sampled | Reference | Greedy gain, 95% interval in percentage points |
|---|---:|---:|---:|---:|
| Deckbuilder ascension 0 | 470 | 473 | 146 | +63.3 to +71.7 |
| Deckbuilder ascension 1 | 468 | 473 | 109 | +70.9 to +78.7 |
| Deckbuilder ascension 2 | 463 | 460 | 70 | +78.4 to +85.3 |
| Deckbuilder ascension 3 | 455 | 444 | 36 | +84.2 to +90.4 |
| Deckbuilder ascension 4 | 393 | 393 | 11 | +75.9 to +83.3 |
| Deckbuilder ascension 5 | 294 | 254 | 3 | +56.2 to +65.0 |
| Hextrade, three players | 134 | 62 | 180 | −15.4 to −3.7 |
| Hextrade, four players | 148 | 72 | 122 | −0.1 to +10.9 |

Deckbuilder beat its scripted bot at every level. The neural player's greedy
win rate fell from 97.9% to 61.3% as difficulty increased. In Hextrade the
greedy player fell 9.6 points behind the three-player reference and led by 5.4
points at four seats. The four-player interval includes zero. Sampling performed
poorly in both multiplayer panels. The comparisons establish performance against
these particular bots, with no claim about expert human play.

Deckbuilder finished 150 updates in 3,608 seconds, with 12,302,555 environment
steps and 115,418 completed games. At update 133 one training episode reached
the cap and 10,000 steps were discarded. Hextrade finished 32 updates in 3,622
seconds with 1,968,155 environment steps. Neither run reported simulator errors
or skipped updates. All final evaluation games completed without errors.

GPU performance was erratic. Hextrade update 28 alone took 996 seconds, of which
968 were recorded in the backward timer. Update 29 took 35 seconds. The old timer
included host and device work. The [new breakdown](../config.md#diagnosing-a-slow-gpu-update)
was tested in a separate build while these jobs ran. A controlled follow-up should
profile GPU learning with CPU actors versus GPU actors on matching training seeds,
record slow batches and compare scores at the same number of decisions.

### Historical context

The archived one-hour PyTorch runs from commit `715400e` recorded 101,493,760
Deckbuilder steps and 10,881,792 Hextrade steps. On seeds 0–479, that Deckbuilder
checkpoint won 478 games on ascension zero and that Hextrade checkpoint won 285
three-player games. Their respective reference baselines won 146 and 180, matching
the new panels. The original full panels recorded 498/500 and 580/1,000 wins.

These counts come from `summary.json`, `latest.csv` and `reference.csv` in the local
experiment archive `runs/m3-20261216-110518/{deckbuilder,hextrade-1024}` of the main
checkout. The archive is outside this worktree. Different training throughput,
settings, system load and single training seeds prevent a causal comparison of
the two engines. The gap in Hextrade is large enough to prioritize reproducing
the historical step budget before changing model capacity.

## Follow-up experiments

The [Deckbuilder audit](deckbuilder-audit.md) reproduces the historical wins,
compares inference devices and fixes a separate hidden-world leak in planning.
The [Hextrade run](hextrade-micro.md) reaches the historical step budget with
a smaller CPU policy and compares actor devices on the original network.

[Matched training budgets](hextrade-size.md) compare two model sizes and
measure the effect of removing public hints. The [mixed league](hexleague.md)
replaces a single player at tables with several learned opponents.
The [Skirmish study](skirmish-search.md) checks every high-scoring policy
flagged in the rule search against three optimal defenses.
