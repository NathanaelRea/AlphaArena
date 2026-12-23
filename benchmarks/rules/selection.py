"""Apply designer-specified playtest constraints before ranking first-seat balance."""

import math
from statistics import fmean


def validate_limits(limits):
    if not isinstance(limits, dict) or not limits:
        raise ValueError("specify at least one playtest limit")
    for key, bounds in limits.items():
        if (
            not isinstance(bounds, list)
            or len(bounds) != 2
            or not all(type(v) in (int, float) and math.isfinite(v) for v in bounds)
            or bounds[0] > bounds[1]
        ):
            raise ValueError(f"invalid bounds for {key}")


def measures(row):
    values = row["scalars"].copy()
    if {"shared", "mean_steps"} & values.keys():
        raise ValueError("reserved metric name in simulator outcomes")
    values.update(
        shared=row["shared_outcomes"] / row["games"], mean_steps=row["mean_steps"]
    )
    if any(not math.isfinite(x) for x in values.values()):
        raise ValueError("non-finite measurement")
    return values


def select(spec, runs):
    """Rank by mean absolute per-run gap, so advantages of opposite sign cannot cancel."""
    limits = spec["limits"]
    validate_limits(limits)
    seeds = spec["seeds"]
    expected = {(rule, seed) for rule in spec["rules"] for seed in seeds}
    index = {(r["rule"], r["seed"]): r for r in runs}
    if set(index) != expected or len(index) != len(runs):
        raise ValueError("incomplete or duplicated training panel")
    summary: list[dict] = []
    for rule in spec["rules"]:
        rows = [index[rule, s] for s in seeds]
        if any(
            row["games"] != spec["games"]
            or len(row["seat_scores"]) != spec["players"]
            or not math.isclose(sum(row["seat_scores"]), 1, abs_tol=1e-5)
            or not all(0 <= s <= 1 for s in row["seat_scores"])
            for row in rows
        ):
            raise ValueError("invalid score panel")
        stats = list(map(measures, rows))
        if (
            any(v.keys() != stats[0].keys() for v in stats)
            or not limits.keys() <= stats[0].keys()
        ):
            raise ValueError("missing or inconsistent measurements")
        means = {key: fmean(v[key] for v in stats) for key in stats[0]}
        failed = [k for k, (low, high) in limits.items() if not low <= means[k] <= high]
        first = [r["seat_scores"][0] for r in rows]
        summary.append(
            {
                "rule": rule,
                "mean": fmean(first),
                "mean_absolute_gap": fmean(abs(v - 1 / spec["players"]) for v in first),
                "metrics": means,
                "failed": failed,
                "by_seed": first,
                "review_seeds": [r["seed"] for r in rows if r["review"]],
            }
        )
    best = min(
        (r for r in summary if not r["failed"]),
        key=lambda r: r["mean_absolute_gap"],
        default=None,
    )
    return {
        "candidates": summary,
        "winner": best["rule"] if best else None,
        "limits": limits,
    }
