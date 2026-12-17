# Validation and ranking

`optimizer/validation.py` holds the two decisions the optimizer makes from measurements: whether a candidate
beats the control (`paired`), and which validated options to keep (`rank`). It uses the Python standard
library only (3.11+) and reads no files. The caller owns seed splits, scheduling, exporting and the CLI.

```
python3 -m unittest tests/test_validation.py     # from the repository root
```

## `paired(control, candidate, minimum, looks=1) -> dict`

`control` and `candidate` are `[training seed][deal]` scores, higher is better. Both must have the same
shape: the same training seeds in the same order, and the same deals in the same order for every seed. Each
value is one deal's score already averaged over seats and opponents, with the same opponents, seats and
randomness for both sides, so a deal's difference comes from the players alone.

| Argument | Meaning |
|---|---|
| `minimum` | The smallest gain worth adopting, in score units, `>= 0`. |
| `looks` | How many times this comparison is examined in total: every interim look, and every candidate screened for the same slot. Decide it before the first look. |

| Key | Holds |
|---|---|
| `decision` | `improved`, `regressed` or `inconclusive` (below) |
| `delta` | Mean of candidate minus control over all seeds and deals |
| `interval` | `[lower, upper]` for `delta` at `confidence` |
| `confidence` | `1 - 0.05 / looks` |
| `standard_error`, `freedom` | The standard error of `delta` and the degrees of freedom of its t interval |
| `minimum`, `looks`, `replicas`, `deals` | The inputs, echoed |
| `scope` | `recipe` with two or more training seeds; `checkpoint` with one |

**Decision.** `improved` when the whole interval is above 0 and `delta >= minimum`. `regressed` when the
whole interval is below 0 and `delta <= -minimum`. Otherwise `inconclusive`: this covers no difference, too
much noise, and a real difference smaller than `minimum`. Swapping the arguments negates `delta` and the
interval and exchanges `improved` and `regressed`.

**Uncertainty.** Training seeds and deals are crossed: every seed plays every deal. The variance of `delta`
is the variance of the per-seed means over the number of seeds, plus the variance of the per-deal means
over the number of deals, minus the variance of all cells over their count (both of the first two contain
it). It is never taken below the seed part or the deal part alone. So seeds that disagree widen the interval
however many deals each played, and a gain that comes from a few deals stays uncertain however many seeds
agree. The interval uses Student's t; the seed part counts `replicas - 1` degrees of freedom and the rest
`deals - 1`, combined by Satterthwaite's formula. With three seeds and a dominant seed part the multiplier
is about 4.3, not 1.96.

**One training seed.** The interval then covers the deals only, and `scope` is `checkpoint`: the decision
is about those two checkpoints, not about retraining the recipe. This is the existing fixed-seed
comparison. Treat only a `recipe` decision as confirmation.

**Repeated looks.** The 5% error is split evenly over `looks` (Bonferroni), which holds for any stopping
rule and any dependence between looks. It is conservative when the looks share data. `looks = 1` is a
single planned test.

`ValueError`: shapes differ, a score is not finite, `minimum < 0`, `looks < 1`, or there is one seed and
one deal.

```python
from optimizer.validation import paired

control = [[0.52, 0.40, 0.61, 0.47], [0.50, 0.44, 0.58, 0.49], [0.55, 0.41, 0.60, 0.45]]
candidate = [[0.58, 0.47, 0.66, 0.52], [0.57, 0.49, 0.65, 0.55], [0.60, 0.47, 0.67, 0.50]]
paired(control, candidate, minimum=0.02, looks=3)
# {'decision': 'improved', 'delta': 0.059..., 'interval': [0.050..., 0.067...], 'scope': 'recipe', ...}
```

### Selection, confirmation and final scoring

`paired` does not know which seeds it is given. The caller keeps three disjoint sets of deals and training
seeds and passes only the right one:

| Stage | Data | `looks` |
|---|---|---|
| Selection (screening) | Selection deals | Candidates screened times looks at each |
| Confirmation | Confirmation deals, fresh training seeds | Planned looks at the survivor |
| Final scoring | Reserved test deals | `1`, once, after every choice is made |

A result from the reserved set must not reach the scheduler or `rank`: once it influences a choice, it is
no longer a final score.

## `rank(options, objective, inference_ms, memory_mb, device) -> dict`

Applies the constraints, then returns

| Key | Holds |
|---|---|
| `winner` | The name of the option to adopt, or `None` |
| `frontier` | Names of the retained options, in input order |
| `rejected` | Name to reason, for every other option |

Every option is in exactly one of `frontier` and `rejected`. Every retained option has a `checkpoint` and a
`recipe` to export.

| Option key | Meaning | Required |
|---|---|---|
| `name` | Unique | always (else `ValueError`) |
| `score` | Strength, higher is better | always |
| `decision` | `baseline`, `improved`, `regressed` or `inconclusive`, from `paired` against the baseline | always |
| `checkpoint`, `recipe` | What to export | always |
| `device`, `batch` | Where and at what batch size the measurements were taken | always |
| `wall_s` | Training wall time | `training-efficiency` |
| `latency_ms` | Mean inference latency per decision | `single-pass`, `strongest` |
| `peak_mb` | Peak memory | `single-pass`, `strongest`, or with `memory_mb` |
| `p95_ms` | 95th percentile latency | with `inference_ms` |
| `search` | Whether the player searches at decision time | `single-pass` |
| `assistance` | Name to setting of each aid (hints, masks, lookahead); a false, zero or empty setting is off | `single-pass` |

A key that is not required may be missing; it stays in the option for the caller to report.

**Constraints**, checked in this order; the first that fails is the reason in `rejected`:

1. `score` is a finite number, and `decision` is one of the four. `regressed` is rejected.
2. `checkpoint` and `recipe` are present.
3. `device` equals the `device` argument.
4. `batch` equals the baseline's batch, or the first option's if there is no baseline. Latency and memory
   at different batch sizes are not comparable.
5. Every measurement the objective and the limits need is present and `>= 0`.
6. `single-pass` only: `search` is false and no lookahead or online teacher is active. Training-only supervision and public input features are allowed.
7. `p95_ms <= inference_ms` and `peak_mb <= memory_mb`, where a limit is given. The latency limit is what
   bounds search under `strongest`.

**Frontier.** An option is dominated, and rejected as `dominated by NAME`, when another is at least as
good on the score and on every cost of the objective, and better on one. Options equal on all of them are
tied and all stay.

| Objective | Costs beside the score | Winner |
|---|---|---|
| `win-rate` | none | Highest score |
| `training-efficiency` | `wall_s` | Lowest `wall_s`, then highest score |
| `single-pass` | `latency_ms`, `peak_mb` | Highest score, then lowest `latency_ms`, then lowest `peak_mb` |
| `strongest` | `latency_ms`, `peak_mb` | The same; search and assistance are allowed |

**Uncertain options.** Inconclusive players cannot displace confirmed players or the baseline. An `inconclusive` option is placed at the baseline's score, whatever it measured:
a gain that was not confirmed counts as no gain. It stays on the frontier only if it is cheaper than the
baseline on a cost of the objective, and it then removes the baseline from the frontier.

**Winner.** Only a `baseline` or `improved` option on the frontier can win. In an exact tie the baseline
wins; a tie between other options gives `None`, as does a frontier with only `inconclusive` options. `None`
means: keep the current player and compare the frontier's options directly.

```python
from optimizer.validation import rank

base = {"name": "base", "score": 0.50, "decision": "baseline", "wall_s": 600, "peak_mb": 400,
        "latency_ms": 1.2, "p95_ms": 2.0, "device": "cpu", "batch": 1, "assistance": {}, "search": False,
        "checkpoint": "runs/base/best.aa", "recipe": "runs/base/recipe.toml"}
wide = base | {"name": "wide", "score": 0.56, "decision": "improved", "latency_ms": 2.5, "p95_ms": 4.0,
               "checkpoint": "runs/wide/best.aa", "recipe": "runs/wide/recipe.toml"}
mcts = wide | {"name": "mcts", "score": 0.70, "search": True, "latency_ms": 40.0, "p95_ms": 90.0}

rank([base, wide, mcts], "strongest", inference_ms=None, memory_mb=None, device="cpu")
# {'winner': 'mcts', 'frontier': ['base', 'wide', 'mcts'], 'rejected': {}}
rank([base, wide, mcts], "single-pass", inference_ms=10, memory_mb=1024, device="cpu")
# {'winner': 'wide', 'frontier': ['base', 'wide'], 'rejected': {'mcts': 'uses search, not a single pass'}}
```
