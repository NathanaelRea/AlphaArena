# What does a strong Skirmish score hide?

Under the [standard rules](skirmish-exact.md), seat zero can force a win on
every board. An optimal player earns exactly 50% against optimal play when
seats alternate. A higher score requires errors by the opponent. Below,
score means one point for a win and half a point for a draw.

## Account for both players' errors

For every recorded action, the [solver](../../games/skirmish/src/solver.rs)
computes the acting player's value before the action and after it against
perfect continuation. The difference is the cost of that decision. Sum the
player's own costs as **lost** and the opponent's as **gained**. Then

    final score = starting value − lost + gained

This holds for every complete game. The [analyzer](../../benchmarks/rules/regret.py)
replays the game, checks the identity and saves the first costly move and
all subsequent mistakes with an alternative action. Each side can give
the lead away repeatedly, so total cost can exceed one point. The positions
visited depend on the opponent. Zero cost along one line tells us little
about unvisited positions. A player already losing by force cannot lose
further value until the opponent makes a mistake.

## Can the solver teach a small network?

Each experiment shuffles one representative of every layout with Python
seed 40123, then withholds a block of 600 layouts. Evaluation plays both
seats on all 600. For each source, generate 12,288 training games, remove
every initial view matching the withheld set, and keep one game per remaining
layout. This excludes layouts from the labels for that experiment. The same
layouts can appear in other experiments, including the earlier rule search.
All evaluations use validation data. The reserved test split stays closed.

In the first block, the tactical bot produced 1,661 unique training layouts.
Of 13,884 decisions, 8,229 still had positive minimax value for the acting
pilot. Both datasets use exactly those positions, without value targets.
The corrected set replaces 913 costly actions with an optimal choice.
The control keeps the original moves. Both have the benefit of oracle
filtering. We trained 12 epochs with minibatches of 256, EMA decay 0.95
and paired training seeds 9400–9407. Scores below are against tactical.

| Training labels | Score | Lost per game | Gained per game |
|---|---:|---:|---:|
| Original actions | 48.21% | 0.269 | 0.251 |
| Corrected actions | 47.63% | 0.075 | 0.051 |
| Corrected student's self-play only, corrected again | 20.52% | 0.347 | 0.052 |
| Original corrected set plus corrected student positions | 51.33% | 0.038 | 0.052 |

The first correction cut loss by 0.194 points per game, with an adjusted
interval of 0.143–0.245. It also removed almost as many opportunities to
profit from the opponent's errors. The score difference was −0.58 percentage
points, interval −5.12 to +3.96. Discarding the original examples caused
one student, seed 9403, to lose all 1,200 games. Keep the source examples
when testing a second round of supervision.

## Replication on the next 600 layouts

With 16 new training seeds, 9500–9515, we compared corrected tactical
examples alone with the same examples plus corrected positions from the
first student's self-play. Both train fresh networks. The combined dataset
is larger and costs more to collect and train on.

| Opponent | Tactical labels | Combined | Score change in percentage points | Lost per game, before → after |
|---|---:|---:|---:|---:|
| Greedy | 44.23% | 64.56% | +20.33 [8.35, 32.32] | 0.648 → 0.307 |
| Reply | 57.21% | 61.26% | +4.05 [−5.24, 13.35] | 0.438 → 0.233 |
| Tactical | 46.98% | 51.97% | +4.99 [1.05, 8.92] | 0.078 → 0.030 |

All three opponents saw lower minimax losses. Score gains against reply
remain uncertain. The [paired intervals](../validation.md) account for the
same training seeds and layouts across arms. We average seats before
computing differences and adjust the approximate 95% family coverage for
ten comparisons in the first experiment and six in the replication.
These intervals omit variation across choices of training layout split.

## Equal training budgets on the third block

All four arms used the same 8,227 corrected tactical examples plus 8,227
more positions. The control repeats the original labels. The student arm
uses corrected positions from its first-stage model. The diverse arm samples
equally from greedy and reply games. Mixed splits the second half among
student, greedy and reply. All sources use minimax-corrected actions and
exclude the same 600 layouts. A short source is reshuffled and repeated
when needed. We used 16 paired seeds 9600–9615. Each final network trained
for 12 epochs on 16,454 examples. Collecting and solving the datasets costs
different amounts, and student positions require a first training stage.

| Additional positions | Score vs greedy | Score vs reply | Score vs tactical | Lost vs greedy / reply / tactical |
|---|---:|---:|---:|---:|
| Repeated tactical | 37.87% | 58.37% | 45.84% | 0.725 / 0.449 / 0.093 |
| Student | 61.81% | 60.46% | 51.44% | 0.381 / 0.269 / 0.040 |
| Greedy and reply | 64.51% | 69.65% | 50.30% | 0.353 / 0.202 / 0.049 |
| Mixed | 74.41% | 72.39% | 51.69% | 0.215 / 0.148 / 0.041 |

Compared with repetition, mixed improved scores by **36.54** percentage
points against greedy [22.32, 50.75], **14.02** against reply [4.55, 23.49]
and **5.84** against tactical [1.41, 10.28]. The intervals adjust for 18
contrasts against the repeated-label control, covering both score and loss.
These comparisons do not establish a difference between mixed and diverse.
All three evaluation styles contributed positions to the mixed training data.

## Can a different defense break the learned strategy?

We challenged each of those 64 models with three [optimal opponents](../skirmish.md#optimal-opponents)
on both seats of every withheld layout. Across 230,400 games the solver
recorded no points given away by these opponents. Each one always wins
when assigned the first seat. The table therefore reports **the trained
model's first-seat score only**. Each column uses the indicated bot's
preferences to choose among equally good minimax moves.

| Training examples | Tactical ties | Reply ties | Greedy ties | Worst per board |
|---|---:|---:|---:|---:|
| Repeated tactical | 85.89% | 63.89% | 33.59% | 27.30% |
| Student | 93.71% | 89.03% | 80.59% | 75.41% |
| Greedy and reply | 92.95% | 91.90% | 67.28% | 65.68% |
| Mixed | 93.60% | 91.89% | 80.14% | 77.42% |

For the last column we take the lowest of three scores separately for each
model and board before averaging. A best response tailored to a model may
find other moves that work even better. This makes the last column an upper
bound on performance against that response. Mixed gained **50.12 percentage
points** over repetition [32.94, 67.30]. Student gained 48.11 [31.88, 64.34]
and diverse gained 38.38 [24.64, 52.11], adjusting for the three comparisons.
The choice of defense was a follow-up to the label-source experiment.

For example, the repeated-label model trained with seed 9600 scored 75% as
first pilot against optimal tactical ties but just 10.33% against optimal
greedy ties. When the position is already lost for the defender, every move
is mathematically equivalent against perfect play. Changing which move the
defender plays can expose a large gap in the student's experience.

## Does teaching every optimal move help?

We reserved the fourth block of 600 layouts for one more comparison. The
[regret tool](../../games/skirmish/examples/regret.rs) can take
`"all_optimal": true` on an input game to enumerate every action preserving
the minimax outcome. The [label collector](../../benchmarks/rules/correct.py)
exposes this with `--all-optimal`. The solver uses the same transposition
table to evaluate the additional choices. Even when several moves preserve
the game value, they can lead to positions of quite different practical
difficulty.

For each training seed 9800–9815 we gave both students the same 16,108
positions. Half came from corrected tactical games, a quarter each from
greedy and reply. In each source we excluded the 600 validation layouts for
this comparison before labeling. Both students used 12 epochs and the
same minibatches. The hard target preserves the source move if optimal
and otherwise uses the first optimal alternative in menu order. The soft
target spreads probability equally over every optimal move.

Taking the worst of three optimal defenses per layout, the hard targets
scored **66.18%** as first pilot and uniform targets scored **55.88%**.
The soft target change was −10.30 percentage points, paired 95% interval
−19.56 to −1.05. This was one planned contrast on a different split from
the other studies. The result supports sticking with a single corrected
choice for this training recipe. It leaves other distributions over
optimal moves untested.

## How much does network size help?

We tested three [size presets](../scaling.md) at 800,000 decisions per
training run. Each used one actor and a single CPU learner thread. Six
training seeds 9200–9205 each used the same training stream across sizes.
Each final checkpoint played tactical on validation seeds 70000–70511.
Reanalysis of the 9,216 games reproduced the native scores to floating
point precision. These are conventional self-play runs, separate from the
supervised learning experiments. The training layouts could recur in play.

| Preset | Parameters | Mean training seconds | Mean score | Lost per game |
|---|---:|---:|---:|---:|
| Micro | 27,821 | 206 | 46.29% | 0.201 |
| Compact | 79,837 | 465 | 48.40% | 0.139 |
| Light | 140,205 | 659 | 53.58% | 0.097 |

The light model's average advantage over micro was 7.29 points, adjusted
interval −11.84 to +26.42. One micro run scored 17.38% and made 218
opening mistakes. Six seeds give wide intervals for both score and loss.
There is no clear size winner here. Performance was measured under shared
machine load. The interrupted light run for seed 9204 restarted from scratch.

### What if each model gets three minutes?

We repeated the comparison with six fresh seeds 9900–9905 on validation
seeds 80000–80511. Models finished their current update when time ran out.
Realized mean training times were 180.6–181.7 seconds. The same opponents
and settings were used. All 9,216 additional games were replayed.

| Preset | Mean decisions | Score vs tactical | Lost per game |
|---|---:|---:|---:|
| Micro | 627,879 | 34.77% | 0.321 |
| Compact | 268,170 | 28.84% | 0.357 |
| Light | 198,114 | 14.06% | 0.555 |

Micro reached over three times as many decisions as light. The observed
ranking reversed, but the adjusted light minus micro interval still
includes zero, −46.69 to +5.29 points. The two studies use different
training and evaluation seeds. Compare sizes within each budget. For quick
CPU screening start small, inspect multiple runs and challenge the candidate
on a longer budget before selecting a model for difficult opponents.

## Reproduction

From the repository root, build the native engine and use a fresh folder.
The included [small config](../../benchmarks/rules/skirmish-small.toml) uses
one layer, width 32 and two heads. Set both bot fields to tactical for cloning.
The label source is a public simulator bot or a student checkpoint. The exact
solver supplies additional game-specific supervision.

```bash
uv run --locked aa build
cargo build --locked --release -p aa-skirmish --lib --examples
out=runs/skirmish-labels
mkdir -p "$out/blind"
solver=target/release/examples/regret
for start in 7000000 9000000 11000000 13000000; do
  sed -e 's/bot = "greedy"/bot = "tactical"/' -e 's/eval_start = 68000/eval_start = 72000/' \
      -e "s/train_start = 100000/train_start = $start/" benchmarks/rules/skirmish-small.toml > "$out/$start.toml"
done
cfg="$out/7000000.toml"
python3 -m benchmarks.rules.layouts "$cfg" --start 10000 --out "$out/boards.json"
python3 - "$out" <<'PY'
import random, sys
from pathlib import Path
from optimizer.store import read, write
folder = Path(sys.argv[1])
layouts = read(folder / "boards.json")
random.Random(40123).shuffle(layouts)
write(folder / "blind/held.json", layouts[:600])
PY
python3 -m benchmarks.rules.correct "$cfg" --games 12288 --holdout "$out/blind/held.json" --out "$out/blind/data"
bash benchmarks/rules/clone.sh "$cfg" "$out/blind" "$solver"
bash benchmarks/rules/aggregate.sh "$cfg" "$out/blind" "$solver"
python3 -m benchmarks.rules.learning "$out/blind"
bash benchmarks/rules/replicate.sh "$out/9000000.toml" "$out/repeat" "$solver"
python3 -m benchmarks.rules.learning "$out/repeat" --mode replication
python3 -m benchmarks.rules.budget "$out/11000000.toml" --out "$out/budget"
python3 -m benchmarks.rules.defense "$out/11000000.toml" "$out/budget" --out "$out/defense" --jobs 2
python3 -m benchmarks.rules.targets "$out/13000000.toml" --out "$out/targets"
```

For the independent model-size experiment, reuse the small config and the
solver built above. Replaying the checkpoints adds a cost outside training.

```bash
sed 's/train_start = 100000/train_start = 2000000/;s/eval_start = 68000/eval_start = 70000/' \
    benchmarks/rules/skirmish-small.toml > "$out/size.toml"
sed 's/train_start = 2000000/train_start = 22000000/;s/eval_start = 70000/eval_start = 80000/;s/eval_count = 16384/eval_count = 8000/' \
    "$out/size.toml" > "$out/time.toml"
for mode in size time; do
  args=(--seeds 9200,9201,9202,9203,9204,9205 --steps 800000)
  start=70000
  if [ "$mode" = time ]; then
    args=(--seeds 9900,9901,9902,9903,9904,9905 --seconds 180)
    start=80000
  fi
  python3 -m benchmarks.scaling "$out/$mode.toml" --out "$out/$mode" \
    --sizes micro,compact,light --games 512 --every 50 "${args[@]}"
  for run in "$out/$mode"/*/9???; do
    python3 -m benchmarks.rules.regret "$out/$mode.toml" "$run/checkpoints/latest.aa" \
      --out "$run/regret" --start "$start" --games 512
  done
  python3 -m benchmarks.rules.learning "$out/$mode" --mode scaling
done
```
