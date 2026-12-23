# Deckbuilder audit

The high win rate reproduced on 1,000 additional validation seeds. The checkpoint learned
effective combat and run-level decisions. The audit found two leaks in sampled
planning and two zero-cost card cycles. The direct agent never called the
sampler, and the cycles led to unfinished games rather than wins.

## Paired evaluation

Greedy EMA checkpoint `runs/hour/deckbuilder/checkpoints/v000150.aa` (SHA-256
`76d4d4b828735da84e52399325ab6ad7302f98277bb6cd649e8676047d0bbaa9`), CPU inference,
seeds 12000–12999. The run used the Deckbuilder config, including shaping and public
threat and action previews. Lookahead was disabled. No reserved test seeds were used.

| Ascension | Direct wins | Reference wins | Only direct won | Only reference won |
|---|---:|---:|---:|---:|
| 0 | 985/1000 | 307/1000 | 680 | 2 |
| 5 | 597/1000 | 4/1000 | 594 | 1 |

At ascension 0 every failure was at the boss. At ascension 5 one unfinished game
counts as a non-win in the table. These comparisons measure one trained checkpoint
against the bundled heuristic. The seeds match across policies, though different
actions can change which random draws occur.

```sh
checkpoint=runs/hour/deckbuilder/checkpoints/v000150.aa
for player in reference "$checkpoint"; do
    for a in 0 5; do
        ./alphaarena eval configs/deckbuilder.toml --player "$player" \
            --set eval.device=cpu --set seeds.eval_start=12000 --set seeds.eval_count=1000 \
            --settings ascension="$a" --seeds 1000 --csv "runs/$(basename "$player")-$a.csv"
    done
done
```

## What the policy did

A temporary instrumented build traced 22,523 decisions on seeds 12000–12199 at
ascension 0. All 196 wins occurred at floor index 8 with seven fights won, positive
HP and no enemies left. The checkpoint chose the normal path at all 400 forks, healed
at all 400 rest sites, and took all 1,200 rewards. Riposte (153 picks), flurry (143)
and pin (119) were frequent picks. Those counts depend on offers. The policy did not
need elite bonuses or card removal to win these games.

For a controlled comparison, the temporary build replaced the chosen action index
with `bot::choose` in selected phases before calling `Deckbuilder::apply`. Combat
includes the mid-card selection phase. The other phases comprise rewards, paths and
rest sites. The network still consumed the resulting states.

| Combat | Other decisions | Wins on the same 200 seeds |
|---|---|---:|
| Reference | Reference | 56 |
| Network | Reference | 124 |
| Reference | Network | 157 |
| Network | Network | 196 |

Both kinds of decisions matter. The reference player's fixed reward order and
heal-only-below-half rule leave substantial room for improvement. These swaps do
not isolate a particular card or rest-site choice.

For a second control, the temporary build encoded `self.redeal(None)` in place of
`self` while applying actions to the real state. This replaces the true draw order
and next enemy intents with canonical values in the privileged fields. Its per-seed
evaluation CSV was byte-identical to the ordinary checkpoint's CSV. That comparison
does not establish identical intermediate logits. The permanent Rust test
`redealing_preserves_public_entities_and_action_previews` recomputes actions and
compares all public fields and legal moves across sampled worlds.

## Planning leak fixed

Previously `redeal` kept the run's actual future encounters, including both options at
unseen forks. The observation key also depended on them. A rollout reaching a later
floor could therefore compare moves using the real future layout. This affected
sampled-world search, including `rollout:reference` where the scripted bot plays out
each candidate. Direct evaluation and the plain reference bot do not ask for worlds.

The simulator now remembers which encounters the player actually saw and samples
all unseen slots without replacement from their respective encounter pools. It
preserves the announced boss. Tests cover swapped hidden plans, equal observation
keys, equal samples with the same RNG seed, and both choices at a fork. Rebuild
the simulator before rerunning historical search comparisons.

```sh
cargo test --locked -p aa-deckbuilder --lib
cargo build --locked --release -p aa-deckbuilder --lib
./alphaarena eval configs/deckbuilder.toml --player rollout:reference \
    --set seeds.eval_start=12000 --seeds 12 --set plan.worlds=2 --set eval.device=cpu
```

The two-world smoke run after the fix won 3/12 versus 2/12 for the reference bot
on those seeds. The sample only verifies that the path runs. It is too small to
measure a search advantage.

## A second planning leak in enemy damage

On 4,000 more validation seeds (60000–63999) at ascension 0, we found
522 matching opening views with distinct underlying states. After the
encounter fix, **seven pairs still had different observation keys**.
For example, on seeds 60736 and 61700 the second gnat shows Buzz.
Its future Bite has a base damage of seven in one game and five in the
other. The player has no way to distinguish these openings. The simulator
copied the hidden damage into every hypothetical world. All four sampling
seeds failed on each of these seven pairs.

The sampler now redraws the base damage from 5–7 while the gnat shows an
opening Buzz. Buzz cannot occur twice in a row, so every other living gnat
has shown at least one Bite and keeps its known value. A regression test
compares the two actual openings, checks that all three values can occur
and preserves revealed damage on subsequent turns.

After rebuilding, **2,088 of 2,088** paired samples agreed on the same
easy openings. On ascension 5 another 231 pairs agreed on all 924 samples.
The three policies used the same openings, so each pair counts once.

We then scanned all 90,000 seeds below the reserved split on each of
six levels. We compared each repeated opening with the first state
displaying that view on that level. Levels 0 through 4 each yielded
48,584 pairs and level 5 yielded 36,416. All **1,117,344** paired
draws agreed across 279,336 pairs. None declined sampling. These were
540,000 starting positions, with seed reuse across levels. The check
does not cover later turns or prove that the sampling distribution is
correct.

To repeat the scan after building the native simulator, run from the
repository root.

```python
from benchmarks.audit.worlds import worlds
from optimizer.runner import BINARY

for level in range(6):
    rows = ({"seed": s, "settings": {"ascension": level}} for s in range(90000))
    data = {"game": "deckbuilder", "games_detail": rows}
    result = worlds(data, "configs/deckbuilder.toml", BINARY, 4)
    print(level, result)
```

We separately ran the [public action check](../audit.md#does-a-direct-player-act-consistently)
on the archived, small and compact models in the [confirmation panel](deckbuilder-rules.md#confirmation-on-new-games).
Across 2,753,294 decisions with multiple legal moves, 21,982 matched an
earlier public view in the same policy and difficulty with different private
fields on a different seed. There were no disagreements. This checks the
recorded greedy choices. It cannot rule out an effect on the probabilities
or any view for which no comparison was available.

```bash
# Use the recorded original-rule panel from the rule study.
python3 -m benchmarks.audit runs/confirm/runs/decktrain/compact-3003/checkpoints/latest.aa/original-0.json \
    --replay configs/deckbuilder.toml --public-actions --allow-cutoffs --worlds configs/deckbuilder.toml
```

## Two zero-cost card loops

On ascension 5 seed 12177 the network picked three copies of sidestep and reached
the mire mother. Decisions 304 through 2000 were all sidestep on combat turn 20,
at 38 HP. Two zero-cost sidesteps can redraw each other indefinitely when only
those cards remain in circulation. Block increases each time and the 40-turn
limit never advances. The evaluator correctly reported a cutoff at 2,000 steps.
The test `sidesteps_can_cycle_without_advancing_the_turn` reproduces the mechanic
in isolation. The gameplay rules remain unchanged. Report cutoffs separately and
keep a decision limit even on games with a turn limit.

A second policy found an independent loop with upgraded Recall.
The [rule study](deckbuilder-rules.md) compares four possible interventions
with unchanged policies and after retraining. The [size study](deckbuilder-training.md)
checks a new 99.2% model across all six difficulties and compares training
stability across initializations.

## Independent action replay

On another disjoint panel of 2,048 validation seeds (5000–7047), direct greedy
play won 2,011 games at ascension 0. Sampling won 2,009. Reference play won 626
and random play won zero. At ascension 5 the corresponding counts were 1,199,
1,166, 11 and zero. All eight evaluations completed without cutoffs.

On ascension 0 the [action audit](../audit.md) reproduced the terminal results
for all 2,048 greedy games and all 2,048 reference games in separate simulator
processes. It verified 228,368 model actions and 210,881 reference actions,
including the reference decision at each step. The panel had 1,913 distinct
initial public views. Recording actions left every field of the original greedy
per-game results unchanged after removing the action lists.

```bash
./alphaarena eval configs/deckbuilder.toml --player runs/hour/deckbuilder/checkpoints/v000150.aa \
    --record-actions --set seeds.eval_start=5000 --set seeds.eval_count=2048 \
    --seeds 2048 --json runs/recorded.json
python3 -m benchmarks.audit runs/recorded.json --replay configs/deckbuilder.toml
```

### Before and after the sampling fix

The [public-view probe](../audit.md#test-whether-planning-can-distinguish-secrets)
found 135 pairs with matching initial observations and distinct underlying states
on the same panel. All 135 had different observation keys on the pre-fix simulator
from `a17b698`. For example, seeds 5033 and 5246 present the same opening. The
updated simulator gave identical observation keys and matching sampled states
on all 135 pairs at four common sampling seeds each. This checks initial views.
The Rust tests additionally exercise decisions later in the run.

### Rechecking the historical 99.6% claim

The archived PyTorch checkpoint at update 6190 reproduced 498/500 validation wins
with EMA weights and greedy CPU evaluation. Both runs lost seeds 44 and 139.
CPU replay matched all win flags and terminal scores. It matched the entire CSV
row in 461 games, with differences in steps or remaining HP in the other 39.
Repeating with automatic GPU selection reproduced all 500 archived per-game
records exactly, with both the versioned checkpoint and the latest snapshot.

On seeds 5000–7047 it won 2,040/2,048. On 12000–12999 it won 997/1,000. All
three panels reported zero errors. The historical agent averaged almost two
elite victories per game, whereas the newer direct policy avoided elite fights.
These are different trained strategies. The old evaluation used the Python
source and config at `715400e`, the main checkout's installed PyO3 simulator,
and the local checkpoint at
`runs/m3-20261216-110518/deckbuilder/checkpoints/v006190.pt`. The installed
checkout and the historical revision have identical Deckbuilder source. The
historical and current simulators need separate checks because their schemas
differ. The rare failures and the severe drop on harder settings make the
difficulty level essential context when reading these numbers.

A separate run of that same historical checkpoint on the hardest ascension,
seeds 5000–7047, gave 1,654/2,048 wins (80.8%) and no errors. The 99.6%
headline therefore describes only the easier setting.

### How much does the inference device matter?

I repeated the archived versioned policy with the same seeds, greedy inference,
EMA weights and simulator. The only intended change was CPU versus automatic
GPU selection. The [comparison tool](../audit.md#compare-two-evaluations)
found the following differences.

| Ascension | Seeds | CPU wins | GPU wins | Changed rows | Win flips |
|---|---|---:|---:|---:|---:|
| 0 | 0–499 | 498 | 498 | 39 | 0 |
| 0 | 5000–7047 | 2,040 | 2,040 | 142 | 0 |
| 0 | 12000–12999 | 997 | 997 | 65 | 0 |
| 5 | 5000–7047 | 1,654 | 1,652 | 209 | 26 |

On the harder panel, 14 games went from wins to losses and 12 went the other
way. Net win counts hid most of the movement. The old engine did not record
the action sequence, so identical final rows might also hide different moves.
These measurements do not identify a particular numerical operation as the cause.

The native evaluator in this checkout always uses CPU for single-frame
prediction. On seeds 5000–6199 I requested CPU and GPU in turn for the native
Deckbuilder model on ascension 5 and the small four-player Hextrade policy.
The GPU requests printed the CPU fallback notice. All 2,400 pairs agreed
move for move. This checks repeatability on CPU only.

## A frozen-policy check on every difficulty

Using the native version 150 checkpoint above, we ran a new 1,000-game
panel at every ascension. Validation seeds 82000–82999 are paired across
all rows and columns. The three rightmost columns use the same weights
with selected public fields removed at inference. Every one of the 30,000
games replayed successfully, covering 3,374,419 actions. Counts are wins.

| Ascension | Reference | Complete inputs | Without threat | Without previews | Without either |
|---:|---:|---:|---:|---:|---:|
| 0 | 340 | 988 | 618 | 951 | 581 |
| 1 | 261 | 985 | 556 | 920 | 483 |
| 2 | 149 | 970 | 472 | 878 | 414 |
| 3 | 87 | 927 | 387 | 808 | 324 |
| 4 | 26 | 834 | 203 | 671 | 180 |
| 5 | 6 | 610 | 145 | 418 | 125 |

The [threat inputs](../../games/deckbuilder/src/schema.rs) give the damage
from visible enemy intents before and after applying current block. The
previews give action damage, block, poison, kills and healing. Removing
threat changed the action sequence on 999 of the 1,000 easiest games,
cost 373 wins and gained three. Among changed games the median first
difference came on decision 15. At ascension 5 every sequence changed,
the median divergence came at decision six, and 500 wins became losses
while 35 losses became wins.

This policy depends on information the game calculates from public state.
A policy trained with the summaries may struggle when they disappear, even
when the raw facts needed to calculate them remain visible. A high win rate
on an easy setting also tells us little about harder difficulties.

```bash
model=runs/hour/deckbuilder/checkpoints/v000150.aa
out=runs/deck-inputs
bash benchmarks/scaling/deckbuilder.sh "$model" "$out"
python3 -m benchmarks.audit.compare "$out/0/full.json" "$out/0/threat.json" --hint-change
```
