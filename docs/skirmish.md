# Relay Skirmish

Two pilots fight for two relays on a 5×5 grid. A pilot wins by knocking out the
opponent or collecting four points. A pilot on a relay must choose between scoring
and firing. All information is public, the initial layout is seeded, and every move
is deterministic. Training rewards are terminal only.

## Rules

Seat 0 starts. By default each pilot begins with 6 HP and 2 energy. Players alternate single
actions. Step, strike and brace restore one energy up to the cap of two. Dash and
burst require and consume both energy.

| Action | Effect |
|---|---|
| Step | Move one square horizontally or vertically. |
| Dash | Move two squares in a straight line. Both squares must be clear. |
| Strike | Deal 3 damage at distance 1 or 2 damage at distances 2–3. Cover on the target square reduces a ranged strike to 1. |
| Burst | Deal 3 damage at distances 1–4, ignoring cover. |
| Brace | Reduce incoming damage by 1 until your next action. Damage cannot fall below 1. |

Walls and the other pilot block movement. Shots need at least one wall-free shortest
orthogonal path to the target. Step, dash and brace earn one point when they finish
on either relay. Strikes and bursts earn none. At the end of 32 actions, the player
with more points wins, with HP as the tiebreaker. A remaining tie earns 0.5 each.
The outcome scalars include each pilot's `hp` and `points`, the total `plies`, and
one of `knockout`, `capture` or `limit` set to 1 for both pilots.

Frames rotate for seat 1 so the current player always started in the top row.
The pilot entities are ordered self then other. Each action points to its target
cell. Cell occupancy is 0 for empty, 1 for self and 2 for other. The text description
uses absolute coordinates, with A and B for the two seats, # for walls, + for cover
and R for an unoccupied relay. Relays are always at (1, 2) and (3, 2), zero-based.

## Opening rules

Use the categorical `opening` setting to compare first-move balance on the same
boards. The rule is applied after layout generation and changes only the starting
pilot state. All differences are visible in the regular pilot fields.

| Opening | Change from standard |
|---|---|
| `standard` (default) | Both pilots start unbraced with 6 HP and 2 energy. |
| `guard` | Seat 1 starts braced against an opening shot. This ends when seat 1 acts, unless it braces again. |
| `handicap` | Seat 0 starts with 5 HP. |
| `slow` | Seat 0 starts with 1 energy and cannot dash or burst on its opening action. |

For example, run the same checkpoint against the same opponent and compare scores
by seat across openings.

```sh
for opening in standard guard handicap slow; do
    ./alphaarena eval configs/skirmish.toml --player runs/skirmish-smoke \
        --opponent reference --settings opening="$opening" --seeds 128 \
        --csv "runs/skirmish-smoke/$opening.csv"
done
```

The simulator schema hash changes with the addition of this setting. The feature
layout is unchanged, and an earlier checkpoint loaded successfully in evaluation.
For a test of adaptation, train a fresh agent per rule with
`--set settings.train.opening=slow --set settings.eval.opening=slow`, substituting
the same desired rule in both places.

## Opponents and evaluation

The three depth-limited reference bots use deterministic negamax. The `bot` setting changes the search
depth and how much it favors scoring and getting close to a relay. These are three
opponents with different styles. The table shows their scores in paired matches on
seeds 0–255. These seeds were used while developing the bots.

| Bot | Search plies | Against greedy | Against reply |
|---|---:|---:|---:|
| greedy | 1 | 128/256 | 92/256 |
| reply | 2 | 164/256 | 128/256 |
| tactical | 3 | 235/256 | 210/256 |

On these seeds greedy self-play ended in 212 knockouts, 20 captures and 24 time
limits. Tactical self-play produced 76 knockouts and 180 captures. Seat 0 scored
180/256 in tactical self-play and 70/256 in greedy self-play. **Play both seats.**
Each seed pair 2k and 2k+1 uses the same layout, with the evaluated seat alternating
by seed. Use an even seed start and an even game count. Different pairs can repeat
a layout. Treat each layout pair as one observation when estimating uncertainty.

### Optimal opponents

Select `--settings bot=optimal` for [full-game minimax](results/skirmish-exact.md).
Among moves preserving the game value it chooses the tactical bot's highest
rated action, using legal order to resolve ties. The variants `optimal_reply`
and `optimal_greedy` use the other two bots to break ties. All three play
perfectly in terms of game outcome. In a forced loss, every move preserves
value. The tie-break can then drastically change which mistakes a learner
makes. Use the [defense experiment](results/skirmish-learning.md) to test all
three. Each concurrent search allocates about 198 MiB of address space.
Changing the bot changes the schema hash but leaves observations and rules
alone. Use the same build for every stage of a new study.

## Reproduce

With the engine built, run from the repository root using a fresh output directory.

```sh
cargo build --release --locked -p aa-skirmish
cargo test --locked -p aa-skirmish -- --nocapture
./alphaarena check configs/skirmish.toml
./alphaarena train configs/skirmish.toml --run-dir runs/skirmish-smoke \
    --set train.total_updates=3 --set train.learner_threads=2 --set train.actor_threads=1
for bot in greedy reply tactical; do
    ./alphaarena eval configs/skirmish.toml --player runs/skirmish-smoke \
        --opponent reference --settings bot="$bot" --seeds 128
done
```

One CPU smoke checkpoint won 29, 18 and 7 games out of 128 against greedy, reply
and tactical respectively. The three-update run verifies the training path. The
shipped config includes the greedy bot in 10% of training opponent draws and uses
reply for evaluation. Keep final test seeds separate from training and selection.

## Additional experimental rules

Three more `opening` values change energy only when a particular move would
be legal at reset. All preserve the layout and leave the default unchanged.

| Opening | Trigger | Effect |
|---|---|---|
| `relay_delay` | Seat 0 could dash onto a relay | Seat 0 starts with one energy |
| `both_delay` | Same | Both pilots start with one energy |
| `burst_delay` | Seat 0 could fire a burst | Seat 0 starts with one energy |

The separate `scoring` setting lasts the whole match. Under `standard`,
bracing on a relay always scores. Under `fresh_brace`, bracing scores there
only if the pilot was unbraced before acting. Starting braced under `guard`
also counts as braced. Under `arrival`, only movement ending on a relay scores.
Under `contested`, a repeated brace scores only when the other pilot is
more than two squares away by Manhattan distance, regardless of walls.

| Additional scoring rule | Effect |
|---|---|
| `channel` | Bracing on a relay spends one energy to score. At zero energy the pilot recharges without scoring. |
| `exposed` | Bracing on a relay scores and leaves the pilot unshielded. |
| `grounded` | Dashing never scores. Steps and braces score normally. |
| `circuit` | Combines exposed and grounded. |

All keep the four-point goal. See the [joint rule comparison](results/skirmish-search.md).

The scoring rule is fixed in the config for both seats. It does not add any
fields to the network input. Changing the rule on a frozen checkpoint tests
transfer without explicitly telling it which rule is active.

The [adaptation study](results/skirmish-adaptation.md) compares exact wins,
reference bots and freshly trained opponents. Run the ordinary Rust suite for
the short scripts and the release-only search for bounded wins.

```bash
cargo test --locked -p aa-skirmish --lib
cargo test --locked --release -p aa-skirmish --lib forced_wins_by_horizon -- --ignored --nocapture
```
