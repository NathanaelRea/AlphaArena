# Find matchup weaknesses and seat effects

Use the native league to play a full round robin on validation seeds. Each distinct
combination of policies plays every cyclic seat rotation on each seed. Run from the
repository root after `uv run aa build`.

```bash
python3 -m benchmarks.matchups configs/toy_mp.toml --seats 2 \
    --players reference random rollout --set plan.sim_steps=50 \
    --seeds 24 --out runs/toy-duels

python3 -m benchmarks.matchups configs/hextrade.toml \
    --players runs/hextrade reference random rollout --set plan.sim_steps=100 \
    --seeds 48 --out runs/hex-matchups
```

Choose a fresh output directory. Pass at least one distinct policy per seat and include
extra policies to test opponent replacements. A run directory resolves to its latest
numbered checkpoint. Use fixed `.aa` paths to compare specific versions. A game with
four policies and three seats plays four tables × three rotations × the number of seeds.
`--seats` overrides the players setting for variable-size games. Fixed two-player games
default to two seats. For single-player games see the [strength ladder](ladder.md).

`--set` accepts planner limits, evaluation settings and simulator options. The driver
disables exact-state lookahead and true-deal diagnostics. [Search players](planning.md)
require hidden-world sampling. External bots may have access to additional information.
Use [Catanatron's caveats](catanatron.md) when interpreting its results. The games
use the configured validation range, so test seeds stay available for final scoring.
Use `--offset 24 --seeds 24` to follow up on a fresh block after testing the first 24 seeds. Use even offsets and seed counts for chess and skirmish.

## Interpret the reports

`report.md` summarizes the observations and matched reruns. `report.json` stores the
resolved players, estimates and uncertainty. The native rating report and game records
remain in `league/league.json` and `league/games.csv`.

- **Relative scores** count a higher score as 1 and equal scores as 0.5. In a multiplayer
  game, two losing players can tie. Read a cell as a comparison within shared tables.
- **Possible blind spots** show the largest negative residual per player against the
  native Bradley–Terry prediction. Its ratings use these same games and a prior draw.
  A residual can reflect sampling noise, the prior or the other players at the table.
- **Observed cycles** list triangles where A outscored B, B outscored C and C outscored A
  on average. In games with more than two seats these comparisons can have different
  table compositions. Follow up with fresh games and alternative rosters.
- **Opponent replacements** are limited counterfactual tests. A pair of games starts
  from the same settings and seed with exactly one opposing policy replaced. We report
  the mean change in the focal player's raw score over all matching tables and rotations.
  Only cyclic permutations are run, so some substitutions have no match. The policy can
  change the subsequent sequence of random events. This measures the effect of a
  replacement on this schedule. Determining which strategy or rule explains it takes a
  separate experiment.
- **Seat differences** compare a player's raw score in each seat with that player's
  mean over the other seats. The roster row averages players equally. An advantage
  can depend on the lineup, random streams or turn order. Test proposed rule changes
  separately on matched seeds, then retrain to check adaptation.

## Uncertainty

A seed is one sampling unit across all tables and rotations. Chess groups adjacent
seeds sharing an opening. JSON includes approximate pointwise Student-t intervals,
omitted for constant samples or one block. Asterisks use a separate simultaneous
Hoeffding margin of `range × sqrt(log(2m / 0.05) / (2n))`, assuming independent seed
blocks. Here `m` counts unordered pairs, seat contrasts and matched replacements,
`n` counts blocks, and the range is one for relative scores and two for differences.
A cycle needs all three edges to clear 0.5 by this margin. The bound is conservative,
particularly on small rosters with few seeds. It covers one fixed report and excludes
training randomness, rating residuals and repeated searches across reports.

Run the tests with `python3 -m unittest discover benchmarks/matchups`.
