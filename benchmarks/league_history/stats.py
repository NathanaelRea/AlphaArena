"""Uncertainty helpers: Wilson and Student-t intervals and paired differences on common seeds."""

from __future__ import annotations

import math
import statistics
from typing import Any

# Two-sided 95% Student-t critical values by degrees of freedom.
_T95 = {
    1: 12.7062, 2: 4.3027, 3: 3.1824, 4: 2.7764, 5: 2.5706, 6: 2.4469, 7: 2.3646, 8: 2.3060,
    9: 2.2622, 10: 2.2281, 12: 2.1788, 15: 2.1314, 20: 2.0860, 30: 2.0423, 40: 2.0211,
    60: 2.0003, 120: 1.9799,
}  # fmt: skip
Z95 = 1.959964


def t_crit_95(df: int) -> float:
    if df <= 0:
        return Z95
    if df in _T95:
        return _T95[df]
    if df > 120:
        return Z95
    keys = sorted(_T95)
    lo = max(k for k in keys if k < df)
    hi = min(k for k in keys if k > df)
    frac = (1.0 / df - 1.0 / lo) / (1.0 / hi - 1.0 / lo)  # linear in 1/df
    return _T95[lo] + frac * (_T95[hi] - _T95[lo])


def wilson_ci(wins: float, games: int) -> list[float | None]:
    if games <= 0:
        return [None, None]
    p = wins / games
    denom = 1.0 + Z95 * Z95 / games
    center = (p + Z95 * Z95 / (2.0 * games)) / denom
    half = Z95 / denom * math.sqrt(p * (1.0 - p) / games + Z95 * Z95 / (4.0 * games * games))
    return [max(0.0, center - half), min(1.0, center + half)]


def mean_ci(values: list[float]) -> dict[str, Any]:
    """Mean with a 95% Student-t interval."""
    n = len(values)
    if n == 0:
        return {"n": 0, "mean": None, "se": None, "ci95": [None, None]}
    mean = sum(values) / n
    if n < 2:
        return {"n": n, "mean": mean, "se": None, "ci95": [None, None]}
    se = statistics.stdev(values) / math.sqrt(n)
    half = t_crit_95(n - 1) * se
    return {"n": n, "mean": mean, "se": se, "ci95": [mean - half, mean + half]}


def paired_diff(a: dict[int, float], b: dict[int, float]) -> dict[str, Any]:
    """Mean of a - b over the seeds both played, with a 95% Student-t interval."""
    seeds = sorted(set(a) & set(b))
    out = mean_ci([a[s] - b[s] for s in seeds])
    return {
        "n": out["n"],
        "mean_a": sum(a[s] for s in seeds) / len(seeds) if seeds else None,
        "mean_b": sum(b[s] for s in seeds) / len(seeds) if seeds else None,
        "diff": out["mean"],
        "se": out["se"],
        "ci95": out["ci95"],
        "better": sum(1 for s in seeds if a[s] > b[s]),
        "worse": sum(1 for s in seeds if a[s] < b[s]),
    }


def regression_status(paired: dict[str, Any], tolerance: float) -> str:
    """`regressed`: the whole interval is below zero. `suspect`: the mean dropped by more than the
    tolerance but the interval still includes zero. `ok` otherwise, `unknown` without two pairs."""
    if paired.get("diff") is None:
        return "unknown"
    hi = paired["ci95"][1]
    if hi is not None and hi < 0.0:
        return "regressed"
    if paired["diff"] < -abs(tolerance):
        return "suspect"
    return "unknown" if hi is None else "ok"
