# How repeatable is a 99.2% win rate?

**The checkpoint reproduced its easy wins. The training recipe was unreliable.**
One 99,541-parameter model won 992 of 1,000 validation games on the easiest
difficulty. Another model of the same size and training budget won zero.
Changing the difficulty or the training seed tells us much more than adding
more games to the first estimate.

## Follow the flagged policy

Four compact models trained independently for about 2.05 million decisions.
We flagged seed 3003 on validation seeds 85000–85999, then kept the models
fixed and played all four on 2,000 more seeds, 87000–88999. All decisions
used greedy EMA inference on CPU unless marked sampled. Every count in the
last two columns is out of 2,000.

| Training seed | First panel, level 0 / 1,000 | Repeat, level 0 | Repeat, level 5 |
|---|---:|---:|---:|
| 3000 | 950 | 1,885 | 616 |
| 3001 | 824 | 1,674 | 333 |
| 3002 | 0 | 0 | 0 |
| 3003 | 992 | 1,984 | 1,215 |

Seed 3002 won just one of 29,973 training games and failed on floor
index three in 999 of the first 1,000 validation games. It still returned
legal actions. We retained it in every comparison. Seed 3003's easy result
repeated at 99.2% (Wilson 95% interval 98.70%–99.51% for that checkpoint,
assuming independent games). Its decline was steep at the hardest levels.

| Level | 0 | 1 | 2 | 3 | 4 | 5 |
|---|---:|---:|---:|---:|---:|---:|
| Greedy wins | 1,984 | 1,979 | 1,945 | 1,875 | 1,613 | 1,215 |
| Sampled wins | 1,951 | — | — | — | — | 939 |

The fresh checks above replayed 3,725,795 actions in 28,000 games without
a cutoff. A later [rule experiment](deckbuilder-rules.md) on 4,000 different
seeds found one Sidestep loop even in this high-scoring policy. A clean
replay establishes consistency for the recorded games only.

## Does the high score depend on damage previews?

We repeated the [frozen-policy check](deckbuilder-audit.md#a-frozen-policy-check-on-every-difficulty)
on compact seed 3003. Each cell counts wins out of 1,000 on seeds
82000–82999. Each column uses the same model and changes only which
public inputs it receives at evaluation. This panel was already used for
the older model. It allows a direct comparison on the same games.

| Level | All inputs | Without threat | Without action previews | Without either |
|---|---:|---:|---:|---:|
| 0 | 994 | 963 | 986 | 979 |
| 1 | 992 | 964 | 968 | 983 |
| 2 | 970 | 900 | 927 | 932 |
| 3 | 937 | 821 | 878 | 870 |
| 4 | 800 | 724 | 687 | 742 |
| 5 | 602 | 522 | 428 | 491 |

All 30,000 traces including the reference control replayed, covering
4,225,438 decisions. One full-input level 4 game reached the limit on
seed 82761 after 1,676 consecutive Sidesteps. It counts as a non-win.

At level 0 the older model fell from 988 to 618 wins when deprived of
threat inputs. The compact model fell from 994 to 963. Despite the
smaller difference, **every** compact trace changed. It lost 35 wins
and picked up four. At level 5 removing action previews cost 256 wins
and gained 82. Removing both groups did less damage than removing one
in some rows. These interactions mean that adding up the two individual
losses would overstate the impact. Two different checkpoints can have
similar headline scores and rely on different features.

## Size, public information and learning rate

The small model uses width 32, one layer and two heads. Compact uses width
48, two layers and two heads. Both use a policy head twice the width of
the network. We kept the game's shaped rewards, mixed training difficulties,
privileged training critic and public fields, except for the no-hints arm
where threat and preview groups were disabled from the start. No model used
lookahead or teacher examples. The small model has 39,749 parameters,
or 39,525 without hints. The model and simulator ran on CPU with two
learner threads and one actor. Training jobs overlapped and the original
compact jobs resumed from checkpoints. These are experience comparisons.
They do not compare training speed.

The screening panel includes every seed from 3000 through 3003. Each
checkpoint played 1,000 games per difficulty. Rates include cutoffs as
non-wins. A training game reaching 10,000 steps was discarded in the small
model's original seed 3000 run. The strict clean-run comparison rejects that
run, so these are descriptive results.

| Model | Learning rate | Level 0 wins / 4,000 | Level 5 wins / 4,000 | Cutoffs across both |
|---|---:|---:|---:|---:|
| Small | 0.001 | 2,927 | 1,394 | 3 |
| Small without hints | 0.001 | 3,172 | 1,311 | 0 |
| Compact | 0.001 | 2,766 | 1,090 | 0 |
| Small | 0.0003 | 3,808 | 1,689 | 1 |
| Compact | 0.0003 | 3,814 | 1,692 | 0 |

After training without the summaries, individual small models won 939,
308, 974 and 951 easy games. The second and third seeds reversed their
relative performance compared with the full-input models. An inference
ablation tells us what an already-trained player uses. It gives a poor
estimate of how well a separately trained player can adapt.

At the lower rate the compact model needed about 2.5 times the parameters
for six additional easy wins and three additional hard wins across
4,000 games per level. This screening result gives little reason to pay
for the larger network. Four training seeds cannot establish equivalence.

## Confirmation design

We compared 0.001 against 0.0003 for the small network with all public
inputs. Within each pair we held the training seed and training stream
start fixed. We alternated order across seeds and used validation games
74000–74999 at levels 0 and 5. The first eight new training pairs showed
a large but imprecise difference, so we added eight more pairs on the same
validation panel. The report retains the first look and the combined result.
It uses [crossed training and game variation](../validation.md), counting
explicit cutoffs as non-wins and adjusting for two levels and two looks.
The decision to extend followed inspection of the first results, so
treat these as exploratory intervals. Screening results are separate.

## What changed after 16 pairs?

Each cell pools 16 runs of 1,000 games on the same validation seeds.
The difference is the lower rate minus the higher rate in percentage points.

| Level | 0.001 wins | 0.0003 wins | Difference | Adjusted interval |
|---|---:|---:|---:|---:|
| 0 | 11,839 (73.99%) | 14,680 (91.75%) | +17.76 | −4.68 to +40.19 |
| 5 | 3,884 (24.28%) | 5,105 (31.91%) | +7.63 | −5.66 to +20.92 |

The first eight pairs favored 0.0003 by 35.75 points on level 0 and
16.99 on level 5. The next eight favored 0.001 by 0.24 and 1.73 points.
The lower rate won 11 of 16 training pairs on level 0 and 9 of 16 on level
5. Its worst easy result was 791 wins compared with zero for 0.001.
There were three training truncations and three evaluation cutoffs at
0.001, versus zero and two at 0.0003.

**Start with the small network and the stock 0.0003 learning rate.**
It avoided the worst failures in this sample. Both intervals still allow
a reversal. Spend the next training budget on independent runs before
increasing width. For rules testing, retain the weak runs too. The
[16-card stress test](deckbuilder-rules.md#stress-test-with-32-more-policies)
used all 32 players.

## Reproduce

Use fresh output directories. The rule variants are built separately
to preserve the default simulator. The scripts assume Linux shared library
paths. The serial loop below is portable across CPU counts but can take
hours. The explicit training seeds identify the recipes. Native parallel
training may yield different checkpoints.

```bash
uv run --locked aa build
out=runs/decktrain
for rule in sidestep recall both cap; do
    bash benchmarks/scaling/deckvariant.sh "$rule"
done
for seed in {3000..3003}; do
    for arm in hints size rate rate-size exhaust recall both cap; do
        bash benchmarks/scaling/decktrain.sh "$out" "$seed" "$arm"
    done
done
for seed in {3004..3019}; do
    bash benchmarks/scaling/decktrain.sh "$out" "$seed" confirm
done
bash benchmarks/scaling/deckcheck.sh "$out"
bash benchmarks/scaling/deckbuilder.sh "$out/compact-3003/checkpoints/latest.aa" "$out/inputs"
python3 -m benchmarks.scaling.deckreport "$out" > "$out/report.json"
```

The [report](../../benchmarks/scaling/deckreport.py) requires every
scheduled run and checks the validation seeds, checkpoint counters,
simulator path, architecture and replay counts. The [follow-up script](../../benchmarks/scaling/deckcheck.sh)
always rechecks training seed 3003, so reproductions never replace it with
a stronger run after inspection. All comparisons used validation seeds.
The reserved test set remains untouched.
