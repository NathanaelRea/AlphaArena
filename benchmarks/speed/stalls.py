"""Report slow PPO updates from existing training metrics, including GPU phase timings."""

import argparse
import json
import math
from itertools import islice
from pathlib import Path
from statistics import median

PHASES = (
    "t_collect",
    "t_ppo",
    "update_s",
    "forward_thread_s",
    "backward_thread_s",
    "loss_s",
    "head_backward_s",
    "device_backward_s",
    "embed_backward_s",
    "max_device_backward_s",
)


def summarize(rows):
    if not rows:
        raise ValueError("no completed updates")
    elapsed = sum(r["update_s"] for r in rows)
    if any(not math.isfinite(r["update_s"]) or r["update_s"] <= 0 for r in rows):
        raise ValueError("expected positive update times")
    timings = []
    last = None
    for row in rows:
        if last is not None and last + 1 != row["version"]:
            raise ValueError("updates must be consecutive")
        last = row["version"]
        ppo = row.get("ppo_timing", {})
        fields = {name: row.get(name, ppo.get(name)) for name in PHASES}
        if not ppo.get("device"):
            # CPU thread timing adds worker seconds and cannot be compared to wall time.
            fields["forward_thread_s"] = fields["backward_thread_s"] = None
        timings.append({"version": last, **fields})
    phases = {}
    for key in PHASES:
        values = [(r[key], r["version"]) for r in timings if r[key] is not None]
        if not values:
            continue
        if any(not math.isfinite(t) or t < 0 for t, _ in values):
            raise ValueError(f"invalid {key}")
        peak, at = max(values)
        phases[key] = {
            "median": median(v for v, _ in values),
            "max": peak,
            "at": at,
            "count": len(values),
        }
    return {
        "updates": len(rows),
        "seconds": elapsed,
        "env_steps": rows[-1]["env_steps"],
        "phases": phases,
        "slowest": max(timings, key=lambda t: t["update_s"]),
        "slowest_fraction": phases["update_s"]["max"] / elapsed,
    }


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("runs", type=Path, nargs="+")
    p.add_argument("--first", type=int, help="compare the first N completed updates")
    args = p.parse_args()
    if args.first is not None and args.first <= 0:
        p.error("--first must be positive")
    results = {}
    for run in args.runs:
        with (run / "metrics.jsonl").open() as f:
            rows = [json.loads(line) for line in islice(f, args.first)]
            if args.first is not None and len(rows) != args.first:
                p.error(f"{run} has only {len(rows)} updates")
            results[str(run)] = summarize(rows)
    print(json.dumps(results, indent=2, allow_nan=False))


if __name__ == "__main__":
    main()
