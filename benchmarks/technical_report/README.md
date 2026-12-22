# Report measurements

The data and tools behind the charts in [docs/technical-report.md](../../docs/technical-report.md). Run everything
from the repository root.

| File | What it holds | Made by |
|---|---|---|
| `data/curves.jsonl` | Oracle move accuracy (tic-tac-toe, Connect Four) and exploitability (Kuhn poker) of every saved checkpoint of the recipe exploration's runs: arms `base`, `ep4` and `e4v`, seeds 1–3, 1M environment steps each | `curves.py` |
| `data/references.jsonl` | The same measures for random play, the reference bots and Kuhn poker's uniform policy | `python3 -m benchmarks.oracles run GAME --player random` (or `reference`), `aa_openspiel.exploit --player uniform` |
| `data/solitaire.jsonl` | Share of training games won per update, one default-recipe Solitaire run (seed 1, 2M steps) | that run's `metrics.jsonl` |
| `data/solitaire-evaluation.json` | The same run's final checkpoint on 480 validation deals, greedy and sampled | `alphaarena eval` with and without `--sample` |
| `data/utilization.jsonl` | CPU and GPU busy, sampled while training Connect Four and Hextrade on each device setup | `utilization.py` |
| `data/time-split.json` | Where an update's time goes, per game | the `epochs2` medians of `benchmarks/speed/results/2026-12-21-device-profile/split.jsonl` |
| `data/gpu-speedup.json` | Speedup of the best GPU setup over the CPU, per game | the medians of `benchmarks/speed/results/devices-2026-12-21.json` |

```sh
python3 benchmarks/technical_report/figures.py          # redraw every chart into docs/images
python3 benchmarks/technical_report/curves.py --out rows.jsonl --bin target/exp/aa-v1 runs/exp/g1/work/*-kuhn_poker-s*/run
python3 benchmarks/technical_report/utilization.py --game hextrade --setup gpu --updates 2 --out rows.jsonl
```

The training runs came from `benchmarks/transfer/explore.py` with the zero-knowledge track's
overrides (see [value-normalization.md](../../docs/results/value-normalization.md)); `curves.py`
measures their checkpoints with `--bin` set to the build they trained with. Measured on the
machine in the report's [hardware](../../docs/technical-report.md#hardware) section, 22 December 2026.
