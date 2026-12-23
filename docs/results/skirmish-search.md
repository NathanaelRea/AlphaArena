# When an even score hides a forced winner

**Keep the standard game as an imbalance diagnostic.** No tested rule pair
makes a convincing case for a balanced replacement. For a tournament, play
each board twice with the seats exchanged. That removes an assignment
advantage for equally capable pilots. It still leaves many boards with
little room for either player to change the outcome against perfect play.

## What perfect play says

We crossed all seven [opening rules and eight scoring rules](../skirmish.md)
on each of 2,400 distinct starting boards. The [exact solver](skirmish-exact.md)
searched through the 32-action terminal rule. These are counts across the
entire layout space, weighted equally. A draw earns half a point.

Before running the grid we set two limits. The first-seat score must lie
within five percentage points of 50%, and at most a quarter of the layouts
may be drawn. Only **slow + grounded** qualified among the 56 combinations.
Slow starts the first pilot with one energy, preventing an immediate dash
or burst. Grounded prevents dashes from scoring for either pilot.

| Opening | Scoring | A wins | B wins | Draws | A score | One-sided groups |
|---|---|---:|---:|---:|---:|---:|
| Standard | Standard | 2,400 | 0 | 0 | 100% | 20/20 |
| Standard | Grounded | 1,740 | 0 | 660 | 86.25% | 14/20 |
| Slow | Standard | 1,440 | 960 | 0 | 60% | 20/20 |
| Slow | Grounded | 1,020 | 1,016 | 364 | 50.08% | 14/20 |

In the last row, the aggregate gap is 0.08 percentage points. Within groups
defined by starting file and upper wall file, the average absolute gap is
**40.5 points**. Each group has 120 cover arrangements. In 14 groups, the
same pilot can force a win in every arrangement. The group check was a
follow-up prompted by the aggregate score. Here is the first pilot's score
by group, with files labeled A–E from left to right.

| Upper wall | Start A | Start B | Start C | Start D | Start E |
|---|---:|---:|---:|---:|---:|
| A | 100% | 100% | 26.7% | 100% | 0% |
| B | 0% | 52.9% | 21.3% | 100% | 0% |
| D | 0% | 100% | 21.3% | 52.9% | 0% |
| E | 0% | 100% | 26.7% | 100% | 100% |

## What the networks learn

In a first screen we trained six small policies per scoring rule under
standard openings, with 1.2 million decisions per run. We required 25–85%
relay captures, at most 25% draws, at most 35% action-limit endings and
a mean of 8–20 actions. These are illustrative design preferences. A game
can reach the limit and still have a winner. Each row averages self-play
with the same greedy checkpoint in both seats, training seeds 9100–9105,
validation seeds 68000–69023. These 1,024 games per policy cover 452 unique
layouts. All 49,152 games and 1,153,464 actions replayed.

| Scoring | A score | Captures | Draws | At limit | Actions |
|---|---:|---:|---:|---:|---:|
| Standard | 93.2% | 81.8% | 7.8% | 9.7% | 10.9 |
| Exposed | 62.1% | 13.3% | 68.4% | 71.2% | 25.6 |
| Channel | 62.5% | 0.1% | 63.3% | 79.7% | 28.0 |
| Grounded | 71.3% | 31.7% | 35.1% | 42.1% | 19.5 |
| Circuit | 58.1% | 3.3% | 73.7% | 79.9% | 27.8 |
| Fresh brace | 64.6% | 0.1% | 53.8% | 67.5% | 25.5 |
| Contested | 66.5% | 0.8% | 53.0% | 61.4% | 24.3 |
| Arrival | 64.3% | 0% | 59.6% | 71.2% | 26.2 |

Only standard passed the gameplay constraints. Its high first-seat advantage
remains. Circuit appeared much closer to fair, but most games became draws
and captures nearly disappeared.

## Check the interaction after retraining

We doubled the training budget to 2.4 million decisions and used eight
fresh seeds 9700–9707 per combination. Training included the greedy bot
as 10% of opponent draws. Evaluation used only the matching trained policy
in both seats. Replaying seeds 74000–75023 verified 32,768 games and
443,042 actions. Each checkpoint saw 468 distinct starting layouts.

| Opening | Scoring | A score | Captures | Draws | At limit | Actions |
|---|---|---:|---:|---:|---:|---:|
| Standard | Standard | 97.3% | 78.7% | 0.5% | 0.6% | 8.6 |
| Standard | Grounded | 79.1% | 46.6% | 34.0% | 35.9% | 17.8 |
| Slow | Standard | 58.6% | 77.9% | 0.2% | 1.1% | 9.3 |
| Slow | Grounded | 60.1% | 45.1% | 34.1% | 37.6% | 18.4 |

Removing dash scoring reduced first-seat score by 18.2 points with standard
openings, but increased it by 1.5 points with slow openings, with the latter
interval spanning −8.3 to +11.4. The interaction was +19.8 points, interval
+5.3 to +34.2. These [paired estimates](../validation.md) use training seeds
and adjacent opening pairs with a six-comparison adjustment. Repeated layouts
across different pairs and selection after earlier experiments limit the
interpretation. Slow alone is worth testing with human players if preserving
short games and the capture objective matters. It leaves an exact first-seat
advantage and deterministic outcomes by starting group.

## Replace the mirror opponent

On all 2,400 layouts, each of the eight models played itself and the other
seven in both seat orders. Each row below includes 19,200 mirror games and
134,400 games with different policies. We replayed all 614,400 games and
7,853,494 actions. Agreement counts games with the same win, draw or loss
as perfect play. Opposing mistakes can cancel, so agreement does not prove
the players used correct moves.

| Opening | Scoring | A score, mirror | A score, different policies | Draws, different policies | Agreement, different policies |
|---|---|---:|---:|---:|---:|
| Standard | Standard | 97.3% | 96.5% | 0.2% | 96.4% |
| Standard | Grounded | 79.2% | 74.4% | 26.1% | 80.4% |
| Slow | Standard | 57.7% | 58.2% | 0.1% | 98.2% |
| Slow | Grounded | 60.0% | 60.7% | 29.5% | 73.7% |

The complete round robin is descriptive. All players used the same training
recipe and can share blind spots. All layouts are included even if encountered
in training. See the [learning study](skirmish-learning.md) for tests that
withhold entire layouts from imitation labels.

## Audit every sweep

Six standard policies won at least 99% of the 1,024 games where they
played themselves as first pilot. In the complete standard round robin,
37 of 64 ordered lineups met that threshold. Two more first-seat models
crossed it only in that evaluation. No other rule pair in the round robin
crossed it. We challenged all eight flagged models against the three
[optimal defenses](skirmish-learning.md#can-a-different-defense-break-the-learned-strategy)
on every layout from both seats. This adds 115,200 replayed games.
The first pilot can always force victory, so every model lost every game
as second pilot.

| Training seed | Original mirror wins / 1,024 | Boards won as first against all three / 2,400 | Lost to at least one |
|---|---:|---:|---:|
| 9101 | 1,024 | 2,366 | 34 |
| 9701 | 1,024 | 2,218 | 182 |
| 9702 | 1,024 | 2,236 | 164 |
| 9704 | 1,014 | 2,359 | 41 |
| 9706 | 1,024 | 2,293 | 107 |
| 9707 | 1,024 | 2,272 | 128 |
| 9700 | 1,008 | 2,305 | 95 |
| 9705 | 996 | 2,189 | 211 |

Every flagged policy had a counterexample. These tests give a lower bound
on the number of vulnerable layouts because the opponent can choose other
strategies. The high win rates were consistent with the rules and seat
assignments. They do not establish that any policy learned perfect play.

### A perfect mirror record with a losing move

On layout 10000, training seed 9701 played against `optimal_reply`.
At action 13 the first pilot had four HP and one point, facing a pilot
with two HP and two points. Both were on relays. The first pilot braced,
then both kept bracing until the second pilot won 4–3. The solver finds
exactly two moves that preserve the first pilot's forced win, stepping to
the center (action index 1) or striking (index 3). Bracing (index 4)
changes its game value from one to zero.

The full sequence of zero-based legal action indices is
`4 1 6 2 1 3 3 1 4 0 1 0 4 6 4 6`. The
[regression test](../../games/skirmish/src/tests.rs) checks the defender's
moves, the available winning choices, the value change and final score.

```bash
cargo test --locked -p aa-skirmish --lib a_mirror_sweep_can_still_miss_a_winning_reply
```

## Reproduce

Run from the repository root. These commands use the checked-in CPU
configuration. The original experiments used a separate release build path
for the simulator. The optimal opponents were added after the first runs.
Changing the bot menu changes schema hashes. Keep a consistent build within
a reproduction. Unfinished training jobs were rerun from scratch in the same
experimental slots. No reserved test data were used.

```bash
uv run --locked aa build
cargo build --locked --release -p aa-skirmish --lib --examples
cfg=benchmarks/rules/skirmish-small.toml
out=runs/skirmish-search
mkdir -p "$out"
python3 -m benchmarks.rules.layouts "$cfg" --start 10000 --out "$out/boards.json"
python3 -m benchmarks.rules.grid "$out/boards.json" --out "$out/grid" --jobs 4
python3 -m benchmarks.rules.strata "$cfg" "$out/grid"
python3 -m benchmarks.rules.search "$cfg" --out "$out/screen" \
  --limits benchmarks/rules/skirmish-limits.json --rule scoring \
  --values standard exposed channel grounded circuit fresh_brace contested arrival \
  --jobs 3 --replicas 6 --steps 1200000 --games 1024
bash benchmarks/rules/factorial.sh "$cfg" "$out/factorial"
for opening in standard slow; do
  python3 -m benchmarks.rules.roundrobin "$out/factorial/$opening" "$out/grid" \
    --out "$out/cross/$opening" --jobs 2
done
python3 -m benchmarks.rules.explorer "$cfg" "$out/boards.json" "$out/grid" \
    --league "$out/cross" --out "$out/map.html"
python3 -m benchmarks.rules.sweeps "$cfg" "$out/boards.json" \
    "$out/screen" "$out/factorial/standard" --out "$out/sweeps"
python3 -m benchmarks.rules.sweeps "$cfg" "$out/boards.json" "$out/factorial/standard" \
    --additional "$out/cross/standard/standard" --out "$out/sweeps-extra"
```

Open `map.html` locally. Change the opening or scoring rule, select a starting
group, then select a seed to see the board and solved outcome. The explorer
works offline. Omit `--league` for an exact-only report.
