# Run budget and cost ledger

`optimizer/budget.py` (Python 3.11+, standard library only) runs native commands such as training,
teacher data generation, search and evaluation against one shared wall-time budget and records what
each attempt cost. Callers decide which steps are already complete and skip them; the budget only
charges and records attempts.

## Contract

```python
from pathlib import Path
from optimizer.budget import Budget

budget = Budget(Path("runs/opt-1/budget"), seconds=4 * 3600, memory_mb=24_000)
cost = budget.run(
    "eval-v3",
    ["uv", "run", "alphaarena", "eval", "configs/toy.toml", "--player", "runs/v3",
     "--json", "runs/v3/eval.json"],
    timeout=900,
)
print(cost["wall_s"], cost["cpu_s"], cost["peak_mb"], budget.remaining)
print(budget.summary())
```

- `Budget(root, seconds, memory_mb=None, *, clock=time.time)` owns the directory `root`. The budget is
  job seconds: the sum of every attempt's wall time, so two concurrent one-minute jobs spend two
  minutes. `clock` exists for tests; timeouts always use real monotonic time.
- `remaining` is the budget minus finished attempts and the elapsed time of attempts still running in
  any live process sharing `root`. It goes negative when the last attempt overran.
- `run(key, argv, *, timeout=None)` refuses to start once `remaining <= 0`, then runs `argv` in a new
  process group with stdin closed, its stdout and stderr in `root/logs/<key>/<attempt>.stdout` and
  `.stderr`. The process group is killed (SIGTERM, then SIGKILL after 5 s) at `min(timeout,
  remaining)` or when the group's resident memory exceeds `memory_mb`. On success it returns the cost:

  | field | meaning |
  | --- | --- |
  | `key`, `attempt`, `id`, `argv` | the step, its 1-based attempt number for that key, a unique attempt id, the command |
  | `status` | `ok` |
  | `wall_s` | accounting-clock seconds from start to exit |
  | `cpu_s` | user plus system CPU seconds of the child and its reaped descendants |
  | `peak_mb` | larger of the polled process-group RSS peak and the child's `ru_maxrss` |
  | `exit_code` | 0 |
  | `stdout`, `stderr` | log paths |

  Otherwise it records the attempt and raises `RuntimeError` naming the status (`failed`, `timeout`,
  `budget`, `memory`, `error` for a command that could not start) with the last 40 lines of stderr
  (or stdout when stderr is empty). A `KeyboardInterrupt` or `SystemExit` kills the group, records
  `interrupted` and propagates.
- `summary()` returns `budget_s`, `spent_s`, `remaining_s`, `memory_mb`, `attempts`, `finished`,
  `running`, a count per status, total `cpu_s`, maximum `peak_mb`, and per key `attempts`, `ok` and
  `wall_s`.

A value that could not be measured is `null`/`None`, never zero: a command that failed to start has
no CPU time or peak memory, and GPU time is not measured. Evaluation inference latency comes from the
evaluation JSON (`latency_ms`, `p95_ms` and `parameters`, see [config.md](config.md)), not from the
budget.

## Ledger

`root/ledger.jsonl` is append-only, written under an exclusive `flock` on `root/ledger.lock` and
fsynced after every append, so several processes and threads may share one root. Each attempt has a
`start` event (reserving the attempt number, with the runner's pid), a `spawn` event (the child's pid)
and exactly one `end` event with the cost and status. Readers skip a torn final line left by a crash.

When a reader finds a started attempt on the same host whose runner process has died, it kills the
orphaned child process group and appends the missing `end` event with status `interrupted`,
`wall_s` estimated from the log modification times (`wall_estimated: true`) and `cpu_s` and
`peak_mb` missing. Later readers see that event, so each failed, interrupted or resumed attempt is
charged exactly once. A resumed run simply opens a `Budget` on the same root; the next attempt of a key
continues its numbering.

## Tests

```sh
uv run python -m unittest optimizer.test_budget -v
```

The tests use a fake clock stored in a file, which the child commands advance, to check budget
exhaustion and in-flight charging deterministically. They also cover failures, start errors, timeouts,
memory limits, torn ledger lines, resume, a SIGKILLed runner, and concurrent jobs.
