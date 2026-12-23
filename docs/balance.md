# Find a planted Hextrade exploit

Can a playtest identify a bad starting choice and verify that removing the offending
rule eliminates its advantage? The [provisions benchmark](../benchmarks/balance/provisions.rs)
grants two extra starting hands (eight cards) to anyone who picks double silk.
This deliberately exaggerated bug exists only inside the benchmark. It leaves the shipped
[Hextrade rules](../games/hextrade/README.md) untouched.

Run both experiments from the repository root. Each prints one JSON report.

```bash
uv run cargo run --release --locked --manifest-path benchmarks/balance/Cargo.toml
uv run cargo run --release --locked --manifest-path benchmarks/balance/Cargo.toml -- --clean
uv run cargo test --release --locked --manifest-path benchmarks/balance/Cargo.toml -- --include-ignored
```

## What the playtest does

1. Play 1,024 four-player boards on seeds 10000–11023. Rotate the evaluated seat
   by seed modulo four. Play each board once with the reference bot in every seat
   and once per legal provision pair with that seat forced to pick the pair. Every
   other decision, including the opponents' provisions, uses the reference bot.
2. Choose the pair that improved the evaluated seat's average score the most.
   Resolve ties by provision ID. The selector sees scores for all ten choices.
3. Freeze that single choice. On each of 8,192 new seeds, 11024–19215, play four
   matched games. Compare the forced and unmodified bot under the suspect rules,
   then repeat both under the original rules. Starting board, seat and initial
   random streams match. The sequence of decisions can diverge. A tie splits one
   point between the winners.
4. Confirm only if the forced choice's advantage and the reduction in that advantage
   after restoring the rules both exceed five percentage points on their lower
   confidence bounds. JSON seed ranges have exclusive ends. Both ranges avoid the
   reserved final evaluation seeds.

For each seed the advantage is a paired score difference in [−1, 1]. The reduction
is a paired difference of those advantages in [−2, 2]. For each mean, subtract
`range_width * sqrt(ln(40) / (2 * seeds))` for a one-sided Hoeffding bound.
Assuming independent seed draws, a union bound gives at least 95% simultaneous
coverage for the two confirmation bounds. The screening scores have no such guarantee.
Repeated runs replay the same boards and do not add evidence.

## Measured result

The planted run selected **silk_silk**. On fresh boards it scored **60.44%** versus
**24.96%** for the ordinary bot. The paired gain was 35.47 percentage points
(lower bound 32.47). With the extra grants removed, forcing the same choice scored
1.64 points below the ordinary bot. The gain therefore fell by 37.11 points
(lower bound 31.11). The benchmark confirmed the exploit.

The clean run selected **copper_copper** on screening and lost 1.03 points relative
to the ordinary bot in confirmation. With identical rules in both arms the reduction
was exactly zero, as expected.

This exercise measures one scripted policy and one opening decision. It cannot
establish that the unmodified game is balanced, discover arbitrary multi-turn
strategies, or predict how retrained opponents would respond.

## Can a learner find the exploit?

The optional [contextual bandit](../benchmarks/balance/bandit.rs) learns one
provision choice from terminal scores. Every other decision still comes from
the reference bot. The original experiment above remains the default.

```bash
uv run cargo run --locked --release --manifest-path benchmarks/balance/Cargo.toml --bin aa-bandit
```

The learner sees which resource its own posts produce least on average. For each
of these four contexts it tries each legal pair once, then uses UCB1 to balance
high average rewards against uncertainty from few visits. Its only feedback is
the final share of the win. The simulator applies the grant to any seat that
qualifies. The learner receives no flag or bonus label. During validation the
frozen policy picks the highest observed mean reward in each context. The JSON
records those choices and visits in the order of the `provisions` list.

Each of three replicas trains from scratch for 4,096 games per ruleset,
using paired boards within a replica and disjoint blocks starting at seed
100000 across replicas. Then all six trained policies play fresh validation
seeds 20000–22047, rotating the focal seat equally. The original policy also
plays under the corrected rules without further learning. Each gain compares
to the reference on the same board, seat and rules.

| Training replica | Gain with grant | Gain after removal, frozen | Gain after removal, retrained |
|---|---:|---:|---:|
| 1 | +37.74 pp | −2.59 pp | −0.44 pp |
| 2 | +37.74 pp | −2.59 pp | +1.32 pp |
| 3 | +37.74 pp | −2.59 pp | +0.10 pp |

Every original learner picked double silk in every context. After retraining,
the mean advantage was **+0.33 percentage points**. The average reduction was
37.42 points. We averaged the three paired results on each validation board
before applying the two bounds above. Their lower limits were 31.74 points
for the original gain and 25.41 for the reduction after retraining. Both
cleared five points.

These bounds cover deal uncertainty for the six fitted policies. They do
not cover new training runs. A small measured residual advantage does not
prove equivalence. Opponents played the same script throughout, so this
experiment leaves adaptation by opponents and full-game learning untested.
