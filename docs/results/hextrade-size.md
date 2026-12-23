# Hextrade at matched training budgets

**Start with the 61,717-parameter CPU recipe.** At about 4.1 million decisions
the 145,461-parameter alternative did not show a clear advantage against
either the bundled bot or an independent neural opponent. The public production
features mattered more to the smaller trained policies than the observed
difference between these network sizes.

## Compare the same amount of experience

Both models use two attention heads. Micro uses width 32, one layer and a
64-unit head. Compact uses width 48, two layers and a 96-unit head. Seeds
2000–2002 are paired, including the training game stream start. We used the
archived micro checkpoints at update 80, between 4,083,492 and 4,111,908
decisions. Compact finished at update 80 with 4,105,777–4,129,572 decisions.
Training used the same self-play mix, public features and privileged critic.
Micro had six learner threads and compact had two. The compact runs resumed
from saved weights, optimizer, pool and counters after interruption, so we
omit a speed comparison. This measures two practical recipes at similar
experience. It cannot isolate network capacity from threading or resumption.

Each model played 1,200 validation games per row with greedy EMA inference,
rotating through every seat equally. Other seats used identical copies of
the named opponent. The reference column uses the reference bot as the
measured player too. [D](hexleague.md) trained separately for about 10.9
million decisions without reference opponents. The columns report win rates
averaged across three training seeds for each learned recipe.

| Other seats | Seats | Reference | Micro | Compact | Compact minus micro, points |
|---|---:|---:|---:|---:|---:|
| Reference | 3 | 35.33% | 46.83% | 43.50% | −3.33 [−22.27, 15.61] |
| Reference | 4 | 27.67% | 38.81% | 39.17% | +0.36 [−12.36, 13.08] |
| D | 3 | 24.33% | 27.69% | 27.06% | −0.64 [−25.69, 24.41] |
| D | 4 | 19.33% | 20.67% | 18.81% | −1.86 [−5.23, 1.51] |

Intervals use [paired training seeds and boards](../validation.md), adjusted
for four comparisons. Three training runs give limited precision. This is
insufficient evidence of an upgrade or of equivalence. Games against reference
used seeds 76000–77199. Games against D used 78000–79199. The D results
illustrate why reference scores alone can be misleading. Changing opponent
also changes the validation panel, so compare columns within a row.

## Which features did the trained policies rely on?

We used the **same micro weights** on the same reference games, removing
one group of public fields at evaluation, then all four. This intentionally
creates a training and evaluation mismatch. The native loader omits the
disabled inputs. The simulator still exposes the ordinary game state. All
36,000 ablation games replayed, covering 5,437,776 actions.

| Inputs removed at evaluation | Three players | Four players |
|---|---:|---:|
| None | 46.83% | 38.81% |
| Production | 23.53% | 23.67% |
| Race | 44.31% | 37.64% |
| Plans | 35.94% | 30.42% |
| Previews | 47.17% | 38.92% |
| All four | 20.17% | 19.08% |

[Production](../../games/hextrade/src/schema.rs) supplies expected income,
resource supply, site yield and the chance that a hex produces. Removing
it cost 23.31 points in three-player games [2.80, 43.81] and 15.14 in
four-player games [0.77, 29.51]. Removing all groups cost 26.67 points
[13.15, 40.19] and 19.72 [3.20, 36.24]. The other individual groups have
intervals spanning zero. These intervals adjust for 12 comparisons, including
the two retraining contrasts below. A large drop can indicate reliance on
the provided representation or difficulty adapting to missing inputs.
It does not show that the information is impossible to learn.

We used reference opponents here because the evaluation settings would
also change the inputs to a learned opponent. The reference bot uses its
own decision logic. Exact lookahead stayed off and the acting policy had
no access to the critic's private fields.

## Retrain without public hints

We trained a fresh width-32, one-layer model from each of the same three
seeds, keeping the same thread count, opponent mix and privileged training
critic as micro. Removing all four public hint groups reduced the parameter
count to 61,397. Training stopped at 4,112,913–4,120,781 decisions. On
the reference panel these models averaged **36.03%** at three seats and
**31.50%** at four, substantially above the frozen policies with all hints
removed. The retrained minus original differences were −10.81 points
[−53.71, 32.09] and −7.31 [−26.39, 11.78]. The wide intervals leave the
size of that remaining gap unclear.

## Does additional training close the gap?

We continued all three runs without public hints to the same 10.88 million
decision target as the longer micro runs. The six checkpoints finished
between 10,887,239 and 10,918,428 decisions, with no training errors, skipped
updates or truncations. The continuations restored optimizer, opponent pool
and counters from the short runs. We checked that update numbers remained
consecutive across restarts.

On a fresh validation panel, seeds 86000–87199, every learned policy played
1,200 games per seat count with the other seats filled by reference bots.
The reference column substitutes another reference bot in the measured
seat. Replay checked all 16,800 games and 2,512,580 actions.

| Players | Reference | Micro | Retrained without hints | Without hints minus micro, points |
|---|---:|---:|---:|---:|
| 3 | 32.50% | 52.94% | 42.11% | −10.83 [−20.28, −1.38] |
| 4 | 27.17% | 44.72% | 35.39% | −9.33 [−15.72, −2.95] |

The intervals account for shared games and paired training seeds, adjusting
for both comparisons in this follow-up. Each of the three policies without
hints scored above the reference and below its matched full-input policy at
both seat counts. With this training budget, the supplied public features
still help. The narrower intervals here reflect how consistently the three
pairs differed. Three seeds remain a small sample, and the earlier and
later panels use different boards.

## Reproduce

Build the engine, reproduce the [micro runs](hextrade-micro.md#reproduce-the-smaller-runs)
and the [independent opponent](hexleague.md#reproduce). The script uses a
fresh output directory. It trains one run at a time for portability. The
recorded experiment overlapped training jobs. No reserved test seeds were used.

```bash
out=runs/hex-size
bash benchmarks/scaling/hextrade.sh "$out" runs/hex-replication runs/hex-replication/3010
bash benchmarks/scaling/hexlong.sh "$out" runs/hex-replication
```

The [size comparison](../scaling.md#compare-archived-checkpoints-at-similar-experience)
pairs the original JSON results by seed. The script checks all recorded
actions through the native simulator. `--factor eval-hints` compares the
same checkpoints with different evaluation inputs. `--factor hints` holds
the network dimensions and thread count fixed and allows different hint
settings during training. These tests share the native simulator and cannot
exclude a bug common to play and replay.
