# Two ways to stall a Deckbuilder fight

The [near-perfect result audit](deckbuilder-audit.md) exposed two repeatable
loops. Both can keep an agent in a single combat turn indefinitely. The
existing 40-turn loss rule never advances. A separate evaluator limit stops
these runs at 2,000 decisions and records an error. We retain those games
as non-wins throughout.

## What the traces show

- Two zero-cost **Sidesteps** draw each other after the discard pile reshuffles.
  Block keeps rising. On ascension 5, seed 87432, the archived model played
  Sidestep on decisions 279–2000. All 1,722 public observations in that
  sequence were different. A detector looking only for identical positions
  would miss the problem.
- Two upgraded **Recalls** cost zero and can each retrieve the other from
  discard. On ascension 0, seed 85393, the small model alternated playing
  Recall and selecting Recall on decisions 131–2000. The legal indices
  changed. Those 1,870 decisions had only four distinct public observations.

The [replay tool](../audit.md#diagnose-cutoffs) resolves the target of each
recorded action before looking for repetition. Small [Rust tests](../../games/deckbuilder/src/game.rs)
reproduce both mechanics without a neural network. A repeated name alone
cannot establish that a game is stuck.

## Candidate rules

Each alternative has a separate simulator build. Exhausting a card removes
it for the rest of a fight. We tried this for Sidestep, upgraded Recall,
and both together. The fourth alternative allows at most 16 cards per turn.
It finishes any pending choice on card 16, then offers only End Turn. The
counter resets at the next turn. Card effects and costs stay unchanged.

The limit gives a checkable bound. There are at most seven fights of 39
playable turns each. Each turn has at most 16 plays, 16 follow-up selections
and one End Turn. Add six rewards, two path choices and two rests. This is
at most **9,019 decisions** under today's rules. Keep a separate evaluation
limit since a finite game can still exceed 2,000 decisions.

For compatibility, the limit appears in the textual description and the legal
moves. Existing checkpoints do not get a new input for how many plays remain.
A human-facing release should display the counter. The main game keeps its
existing rules. These are opt-in experiments.

## Screening with unchanged policies

We paired 2,000 games per cell on validation seeds 87000–88999. The table
shows wins and, in parentheses, unfinished games. The small policy is
training seed 3000 from the [size study](deckbuilder-training.md). The
archived policy is the native version 150 checkpoint. All use greedy EMA
inference where applicable. The provisional cap was tested after seeing
the exhaustion results on this same panel.

| Policy | Level | Original | Exhaust Sidestep | Exhaust Recall+ | Both | Limit 16 |
|---|---:|---:|---:|---:|---:|---:|
| Reference | 0 | 585 | 576 | 585 | 576 | 585 |
| Reference | 5 | 12 | 12 | 12 | 12 | 12 |
| Small | 0 | 1,943 (3) | 1,930 (2) | 1,946 | 1,932 | 1,945 |
| Small | 5 | 1,024 | 944 (1) | 1,038 | 947 | 1,024 |
| Archived | 0 | 1,971 | 1,972 | 1,971 | 1,972 | 1,971 |
| Archived | 5 | 1,172 (3) | 1,080 | 1,172 (3) | 1,080 | 1,172 |

Exhausting either card alone left the other loop available. Exhausting
both cost the archived policy 92 wins at level 5. The 16-card limit
finished all six stalled games, with two wins and four losses. The
11,994 previously completed games had identical recorded moves and results.

## Confirmation on new games

We fixed the 16-card rule and tested it separately on seeds 60000–63999.
Each of the same three players plus the compact model from training seed
3003 played both levels under both rules. That gave 32,000 paired games
and 8,282,899 replayed actions across the two builds.

| Policy | Level | Original wins | Original cutoffs | Wins with cap | Cutoffs with cap |
|---|---:|---:|---:|---:|---:|
| Reference | 0 | 1,248 | 0 | 1,248 | 0 |
| Reference | 5 | 23 | 0 | 23 | 0 |
| Small | 0 | 3,875 | 8 | 3,882 | 0 |
| Small | 5 | 2,036 | 1 | 2,036 | 0 |
| Archived | 0 | 3,944 | 0 | 3,944 | 0 |
| Archived | 5 | 2,362 | 3 | 2,363 | 0 |
| Compact | 0 | 3,972 | 1 | 3,973 | 0 |
| Compact | 5 | 2,406 | 0 | 2,406 | 0 |

All nine Recall loops and four Sidestep loops finished under the cap.
Nine became wins and four became losses. The other **31,987 games**
kept identical recorded actions and outcomes. No new cutoffs appeared.
Those games share boards across players and difficulties. The counts
describe this panel, without assuming 32,000 independent draws.

Prefer the cap for the next human playtest. Check whether it interrupts
legitimate long combinations, whether the limit is easy to anticipate
and whether players deliberately repeat a move up to the limit. These
tests do not establish that 16 is the best number or that every possible
policy will finish before the evaluator stops it.

## Retraining

We trained four new small policies per alternative for approximately
2.05 million decisions each on the same four training seeds as the original.
Each policy then played 1,000 games per level on seeds 85000–85999.
Counts include all training seeds, including those that learned little.

| Rule | Level 0 wins / 4,000 | Level 5 wins / 4,000 | Evaluation cutoffs across both |
|---|---:|---:|---:|
| Original | 2,927 | 1,394 | 3 |
| Exhaust Sidestep | 2,763 | 1,186 | 1 |
| Exhaust upgraded Recall | 3,850 | 1,565 | 2 |
| Exhaust both | 2,984 | 1,253 | 0 |
| Limit 16 | 2,935 | 1,392 | 0 |

One original run discarded a 10,000-step training episode. There were no
training truncations with the limit. The cap still allowed a weak player
to emerge from seed 3002. The results support a termination fix. Four
training seeds give little precision for smaller changes in difficulty.

## Stress test with 32 more policies

We reran every [learning rate confirmation](deckbuilder-training.md#what-changed-after-16-pairs)
checkpoint on the same 1,000 validation seeds (74000–74999) at both levels
under the cap. Of 64,000 paired games, all five original cutoffs finished
(one win, four losses). No new cutoff appeared. All 63,995 games that
previously finished kept their win or loss.

**One completed game changed its moves.** On level 0, training seed 3006
at 0.0003 played 58 consecutive Sidesteps on game seed 74711. Under the
limit it played 16, ended the turn, played another 16 and ended the turn
again. Both wins left 36 HP. The capped game took 254 decisions instead
of 296. This is a concrete cost of the rule. It can interrupt a sequence
that a player would eventually leave voluntarily. The other 63,994
completed records matched exactly. These are repeated policies on shared
openings, so the counts describe coverage, not independent trials.

## Long repetitions that end on their own

The [whole-game scan](../audit.md#find-repetition-in-completed-games)
found repeated moves spanning at least 33 decisions in **75 of the 64,000**
original games. The longest run in each of the five cutoffs stayed within
one turn (four Sidestep, one Recall). The 58-Sidestep win was the only
other game whose longest qualifying run lacked End Turn.

In the other 69 games the repeated sequence **advanced the turn clock**.
Four ended in wins and eight in losses at zero HP. The remaining 57
reached the game's 40-turn loss rule. Those players had positive HP in
the terminal description. The simulator [sets the HP scalar to zero for
every loss](../../games/deckbuilder/src/game.rs), so the scalar alone
cannot distinguish those cases. For example, training seed 3016 at
0.0003 on level 5 repeated End Turn, Sidestep, three Guards and Cull for
169 decisions on seed 74927. It lost with 37 HP left.

These are examples of a policy failing to make progress across turns.
The 16-card rule leaves all 69 records unchanged. A useful next test is
whether a player can recognize a losing defensive pattern early enough
to save an attack card. To measure coverage, we also replayed all 28,487 completed losses and
read HP from each final simulator description. There were 76 turn-limit
losses (30 easy and 46 hard). The scan found 57 of 76, or **75%**. The
other 19 lacked a qualifying repeated sequence. This threshold came from
inspecting the games and should be checked on new players.

## Reproduce

Build the stock engine first. The [variant script](../../benchmarks/scaling/deckvariant.sh)
runs the mechanics tests and builds each shared library and config under a
separate target directory. Use those configs for replay. The variants
intentionally share a frame schema so the same weights can play all rules.
A matching schema hash alone does not identify the rules. Avoid building
the stock library with all Cargo features enabled.

```bash
uv run --locked aa build
for rule in sidestep recall both cap; do
    bash benchmarks/scaling/deckvariant.sh "$rule"
done
# Run the training commands in the size study, or point these paths at existing runs.
small=runs/decktrain/full-3000/checkpoints/latest.aa
compact=runs/decktrain/compact-3003/checkpoints/latest.aa
archived=runs/hour/deckbuilder/checkpoints/v000150.aa
for player in reference "$small" "$archived"; do
    bash benchmarks/scaling/deckrules.sh "runs/screen/$player" "$player"
done
for player in reference "$small" "$compact" "$archived"; do
    bash benchmarks/scaling/deckrules.sh "runs/confirm/$player" "$player" confirm
done
for seed in {3004..3019}; do
    bash benchmarks/scaling/deckstress.sh runs/decktrain "$seed"
done
for report in runs/decktrain/stress/*.changes; do
    name=$(basename "$report" .changes)
    python3 -m benchmarks.audit "runs/decktrain/$name.json" \
        --replay configs/deckbuilder.toml --allow-cutoffs --repetitions 33 \
        > "runs/decktrain/stress/$name.repeats"
done
```

Historical checkpoints are local artifacts. A new training run tests a new
policy. The paired checks compare game outcomes and recorded action indices,
which can sometimes refer to different moves when legal lists change.

## Could a different player save those fights?

We replayed all 76 turn-limit losses from the stress test. At the start
of each playable turn in the final fight, we made a fresh copy of the
game by replaying the original decisions up to that point. The bundled
reference bot then played every remaining decision, including later
fights, within the same 2,000-decision budget. The 2,964 continuations
all finished. The losses occurred on 55 game seeds across two difficulty
levels. Only 12 of 32 trained players had any such loss. Three players
(full-3012, full-3005 and full-3014) accounted for 58 of the 76.

| Takeover in the last fight | Cleared this fight, including wins | Won the entire game |
|---|---:|---:|
| Turn 1 | 30 | 15 |
| Turn 5 | 21 | 13 |
| Turn 10 | 21 | 11 |
| Turn 20 | 4 | 2 |
| Turn 39 | 0 | 0 |
| Any of 39 turns, choosing in hindsight | 42 | 32 |

A winning continuation establishes that a particular loss was avoidable
on the simulated seed. A failed attempt leaves the question open. On
level 5, model slow-3016, seed 74927, the bot won on taking over at
decision 94 (turn 2). At decision 87 (turn 1) it beat the enemy but lost
later. Waiting until turn 3 also lost the game. Different actions can
change subsequent draws.

### Test the cost of switching during normal play

A player cannot know which fight it will lose. We therefore tested a
fixed rule across the entire original panel. The first time **any** fight
reaches turn 10, the public turn counter triggers a permanent switch to
the reference bot. The diagnostic above starts from the final fight
only. An earlier fight can trigger this rule first.

| Level | Games | Switches | Gained wins | Lost wins | Net wins |
|---|---:|---:|---:|---:|---:|
| 0 | 32,000 | 8,370 | 669 | 1,491 | −822 |
| 5 | 32,000 | 10,134 | 369 | 2,126 | −1,757 |

The switch recovered 12 of the 76 turn-limit losses. Across the full
panel it cost **2,579 wins** (4.03 percentage points). Every switched
game finished. Original evaluator cutoffs count as non-wins. The trigger
was chosen after examining the failures, and the same validation games
were reused. These are descriptive counts.

**Keep the neural player in control.** A long fight alone is a poor
reason to replace it. A follow-up could test a trigger based on several
turns without dealing damage and return control after a single fight.
Count sacrifices on previously won games and use fresh openings to test
any candidate selected here.

### Reproduce the takeovers

Use the original evaluations from the [training study](deckbuilder-training.md).
The [takeover audit](../../benchmarks/scaling/deckrescue.py) checks the
original action traces before branching. Each timeout lists results in turn
order, with decision numbers starting at one. A branch marked `cleared`
finished the fight but lost later. The separate `takeovers` list contains
only games that triggered the fixed rule. Older traces need the original
decision limit supplied explicitly.

```bash
mkdir -p runs/rescue
for file in runs/decktrain/{full,slow}-{3004..3019}-{0,5}.json; do
    python3 -m benchmarks.scaling.deckrescue "$file" --legacy-limit 2000 \
        --trigger 10 > "runs/rescue/${file##*/}"
done
```
