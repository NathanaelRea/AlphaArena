# Multiplayer opponent audit, 22 December 2026

The near-perfect Skirmish results were against **uniform random actions**. The same
checkpoint scored 45.3% against the reply bot. The near-perfect chess result belonged
to **Stockfish**. A 1.000 in the Kuhn poker transfer report meant one chip per hand.

These checks used local run artifacts under `runs/`, which are excluded from Git.
Replays used the installed native engine. They check the recorded opponents, seat
assignment and scoring paths but share the simulator and policy implementation.
All seed ranges below are validation ranges, with inclusive endpoints.

## Skirmish

I read the roster in `skirmish/matchups/league/league.json` and counted each ordered
lineup in `games.csv`. The model was the greedy EMA policy from
`skirmish/control/checkpoints/v000186.aa`. The simulator's reference bot was
`reply` and the opening used the standard rules. The native `random` player samples
a legal action index in `Player.act`, bypassing both the model and the reference bot.

| First policy | Opponent | Wins | Draws | Losses | Score |
|---|---|---:|---:|---:|---:|
| Model v186 | random | 255 | 0 | 1 | 99.61% |
| Reply | random | 254 | 0 | 2 | 99.22% |
| Model v186 | reply | 98 | 36 | 122 | 45.31% |

Each pair played both seat assignments on seeds 128–255. Each seed pair 2k and 2k+1
shares a layout. This gives 256 games but 64 board samples per comparison. The model
won all 128 games as seat zero against random and 127 as seat one. Against reply its
pointwise paired-board 95% t interval for mean score was 35.7–54.9%.

I independently ran all six ordered lineups through `eval` with seat zero as the
measured player. This keeps the random streams attached to the same seats as in
`league`. All 768 score vectors and game lengths matched by seed. For example, to
check games where random moved first, use the following command.

```bash
./alphaarena eval configs/skirmish.toml --player random \
  --opponent runs/skirmish/control/checkpoints/v000186.aa --seat 0 \
  --set seeds.eval_start=128 --seeds 128 --json -
```

On a separate block, seeds 256–511, ordinary alternating-seat `eval` gave v186
256 wins in 256 games against random. Reply won 254, drew one and lost one.
Both policies dominate this opponent. For comparison, the v186 ladder on seeds
128–255 scored 95.7% against greedy, 45.3% against reply and 16.4% against tactical.
The model trained with the greedy setting. These evaluations reused a checkpoint and
some boards, so they do not measure variation across independent training runs.

## Chess

All seven candidate files in `chess/ladder/` had seeds 0–95 once each, alternating
the measured seat, sharing openings in adjacent pairs. Every reported score matched
the measured seat's entry in the score vector. Every opponent was `reference`,
resolved by the settings in each JSON file. The model was v89. The following rows
show win, draw and loss counts **from the model's perspective**.

| Bot | Wins | Draws | Losses | Model score |
|---|---:|---:|---:|---:|
| Greedy | 27 | 55 | 14 | 56.77% |
| Stockfish 100 nodes, 90% random | 73 | 23 | 0 | 88.02% |
| Stockfish 100 nodes, 75% random | 71 | 22 | 3 | 85.42% |
| Stockfish 100 nodes, 50% random | 58 | 24 | 14 | 72.92% |
| Stockfish 100 nodes, 25% random | 20 | 28 | 48 | 35.42% |
| Stockfish 100 nodes, 0% random | 0 | 1 | 95 | 0.52% |
| Stockfish 1,000 nodes, 0% random | 0 | 1 | 95 | 0.52% |

I reran both zero-randomness rows using `chess/pilot/checkpoints/v000089.aa`,
`--opponent reference`, `--set settings.eval.reference_random_pct=0` and the
corresponding `settings.eval.reference_nodes`. All 192 native game detail records
matched exactly. The 100-node draw hit the move cap on seed 24. The 1,000-node draw
on seed 72 did not hit the cap. A checkmate rate of 95/96 counts games ending by
mate, regardless of which side delivered it.

## Short transfer evaluations

I inspected the saved per-opponent records under `transfer/*/completed/`. I then
reran the recorded native eval commands for the `added` Skirmish teacher and
`final17` Kuhn zero-knowledge transfer replica, first on their original seeds
0–11 and then changing only the evaluation range to 12–251. Each run measured one
alternating seat. There were no simulator errors.

| Policy | Opponent | Original wins / 12 | Additional wins / 240 | Additional mean objective |
|---|---|---:|---:|---:|
| Skirmish teacher-trained model | random | 12 | 219 | 0.917 score |
| Skirmish teacher-trained model | reply | 0 | 4 | 0.104 score |
| Kuhn policy | reference | 11 | 151 | +0.004 chips |
| Kuhn policy | random | 11 | 176 | +0.533 chips |

The Kuhn policy's original 11 wins against the reference yielded +12 chips across
12 hands. The short integration profile tests execution. The result on additional
hands illustrates why the reported mean return and the win rate must be kept
separate. The additional block was disjoint from the first 12 seeds but can overlap
other validation experiments.

## Reporting checks

The [matchup tool](../matchups.md) now reports counts of higher, equal and lower
scores alongside the relative score. It independently recomputes pair counts and
scores from the league CSV and refuses mismatches with the native summary. In
multiplayer tables two losing players can tie on score. The relative score is
therefore unsuitable as a literal win rate. The unit tests include constant draws,
incorrect aggregates, missing pairs and clustered openings.
