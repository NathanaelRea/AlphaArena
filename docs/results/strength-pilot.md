# Strength pilot on the Mojo engine, 22 December 2026

The first check exercised the full transfer workflow on 15 games. All 15 completed both
greedy and sampled evaluation with the training budget matched. The integration profile
uses one training seed, a 256-step target and 12 evaluation games. This verifies the
workflow only. No reserved test games were used.

```bash
python3 benchmarks/transfer/cli.py run --profile integration --recipes ppo_default \
  --tracks zero_knowledge,sampled --require-all --recover --out-dir runs/transfer/all
```

The [transfer guide](../transfer.md) lists optional dependencies. This run included
Stockfish 17.1, Catanatron and OpenSpiel. Check the unavailable section of the report
when reproducing it, since optional dependencies may be absent.

## Memory, delayed rewards and exploration

The [diagnostics](../diagnostics.md) used the zero-knowledge recipe at length six.
The development game served only to exercise the freeze procedure with one candidate.
Each diagnostic trained from scratch with seeds 2000, 2001 and 2002, using the
configured 32-wide network and 103,680 decisions per seed after update rounding.

```bash
python3 benchmarks/transfer/cli.py run --profile controls \
  --games tic_tac_toe,diagnostic_delay,diagnostic_recall,diagnostic_chain \
  --splits additional --recipes ppo_default --tracks zero_knowledge,sampled \
  --recover --require-all --out-dir runs/transfer/controls
for run in runs/transfer/controls/work/transfer-*/ppo_default/diagnostic_recall/zero_knowledge/r*; do
    ./alphaarena eval configs/diagnostic_recall.toml --player "$run" --seeds 480 --settings length=10
done
```

All nine checkpoints won 480/480 validation games with greedy play and with sampled
play. At length ten, each recall checkpoint won 232/480 with greedy play. The eight-action
history no longer includes the initial acknowledgement. These scores use the same
480 seeds across checkpoints. The task exposes the boundary of the observation window,
so a larger network with identical inputs cannot recover the cue.

## Automated memory selection

In a separate [length-ten training experiment](../diagnostics.md#can-the-optimizer-repair-the-recall-failure),
the optimizer selected a 16-action window. Across three fresh confirmation replicas on
192 matched validation seeds, mean accuracy rose from 48.78% with the configured window
to 100%. Disabling history scored 48.78%. The estimated gain over the control was
51.22 percentage points with a paired interval of 36.13 to 66.30 points.
Both history-enabled networks had 20,589 parameters. This tests a known information
bottleneck with a forced public acknowledgement. It provides no evidence yet that
a longer history helps on other games.

## Five-minute Deckbuilder run

One CPU run with the shipped shaping terms, a 128-wide three-layer model and seed 2000
completed 34 updates and 2,072,453 decisions with zero simulator errors and zero skipped
updates. Training took 315.2 seconds including the final update, slightly beyond the
timed benchmark's 5% tolerance. Other tests shared the machine. This was a standalone
pilot, outside the zero-knowledge and timed transfer comparisons.

```bash
./alphaarena train configs/deckbuilder.toml --run-dir runs/pilot/deckbuilder \
  --set train.seed=2000 --set train.time_limit_minutes=5 --set eval.every=25 --set eval.games=120
python3 -m benchmarks.ladder deckbuilder --player runs/pilot/deckbuilder --out runs/pilot/greedy --games 120
python3 -m benchmarks.ladder deckbuilder --player runs/pilot/deckbuilder --out runs/pilot/sampled --games 120 --sample
```

Wins on the same 120 validation seeds per level, using the final EMA checkpoint.

| Ascension | Greedy | Sampled | Reference |
|---|---:|---:|---:|
| 0 | 15 | 3 | 40 |
| 1 | 10 | 1 | 30 |
| 2 | 7 | 0 | 25 |
| 3 | 1 | 0 | 8 |
| 4 | 0 | 0 | 2 |
| 5 | 0 | 0 | 0 |

Greedy play trailed the bot by 20.8 percentage points at ascension 0. The paired 95%
interval for the difference was −31.3 to −10.4 points over deals. This excludes training
variability. The historical one-hour PyTorch run had about 49 times as many decisions.
A comparison between engines needs matched training budgets and multiple seeds.
