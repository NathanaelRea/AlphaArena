# Adapted from AlphaDefect (https://github.com/hmty-CHEN/AlphaDefect-Public, MIT, (c) 2026 Qiyue Chen), tools/sprt.py at 51b6ccb.
"""Paired sequential probability ratio test (PRD E2): is player A better than player B?

Both play the same seeds (in multiplayer games: the same seat against the same opponents on each seed), so
results pair up seed by seed. Each pair gives two scores in [0, 1]: single-player, 1 for a win and 0
otherwise; multiplayer, each side's score in its seat (1 for a win, 0 for a loss, a share for a tie). Games
that end in an error count as 0 for that side.

The test (AlphaDefect's, generalized from wins to scores). Pairs where both sides score the same carry no
information about which is better; the rest are split between the two sides:

    x = sum over seeds of max(a - b, 0)        how much A beat B by, over the seeds where A did better
    y = sum over seeds of max(b - a, 0)        the same for B
    d = max(d_min, (x + y) / n)                the discordance (the share of seeds with one winner, for wins)

With wins and losses, x and y count the seeds that only A, or only B, won. Given that the sides differ, A is
the better one with probability 1/2 under H0 (no difference) and q1 = min(q_max, 1/2 + delta / (2 d)) under
H1 (A's mean score is higher by `delta`). The log-likelihood ratio and Wald's bounds are

    LLR = x ln(q1 / 0.5) + y ln((1 - q1) / 0.5)
    accept H1 when LLR >= ln((1 - beta) / alpha), H0 when LLR <= ln(beta / (1 - alpha)), else keep playing.

d is estimated from the games so far (a plug-in, as in Fishtest-style tests), floored at d_min = 0.1 so a
few early games cannot make q1 extreme. With fractional scores x and y are sums of fractions: a seed where
A scored 1/2 and B 0 counts half as much as a win, and since a difference's variance is at most its
absolute value this is conservative (it moves the LLR no faster than wins and losses would). Reported with
it: the mean difference (a - b) and its 95% normal interval, which is AlphaDefect's interval for wins.

The comparison is played in batches (`[sprt] batch` seeds) and the test runs on every pair so far after each
batch, until a bound is crossed, `max_games` pairs are in, or the seeds run out (undecided).

    r = sprt([1, 0, 1, 1], [0, 0, 1, 0], delta=0.03, alpha=0.05, beta=0.05)
    r["verdict"]        # "H1", "H0" or "undecided"
"""
from __future__ import annotations

import math
from typing import Sequence

import numpy as np

D_MIN = 0.1             # floor on the estimated discordance (AlphaDefect)
Q_MAX = 0.95            # cap on q1 (AlphaDefect)

VERDICTS = {"H1": "A is better than B (accept H1)",
            "H0": "A is not better than B by delta (accept H0)",
            "undecided": "undecided"}


def bounds(alpha: float, beta: float) -> tuple[float, float]:
    """Wald's bounds (lower, upper) on the log-likelihood ratio."""
    return math.log(beta / (1 - alpha)), math.log((1 - beta) / alpha)


def sprt(a: Sequence[float], b: Sequence[float], delta: float, alpha: float = 0.05, beta: float = 0.05, *,
         d_min: float = D_MIN, q_max: float = Q_MAX) -> dict:
    """The test on paired scores `a[i]`, `b[i]` (same seed, same seat). Returns n, both sides' mean scores
    and wins (score 1), x and y (`a_better`, `b_better`), the discordance d, the mean difference a - b with a
    95% interval, q1, the LLR, its bounds and the verdict (H1: A better by delta; H0: not; or undecided)."""
    if not 0 < alpha < 1 or not 0 < beta < 1 or delta <= 0:
        raise ValueError("sprt: need 0 < alpha, beta < 1 and delta > 0")
    av = np.asarray(a, np.float64)
    bv = np.asarray(b, np.float64)
    if av.shape != bv.shape or av.ndim != 1:
        raise ValueError(f"sprt: {av.shape} scores for A, {bv.shape} for B: they pair up one to one")
    n = len(av)
    diff = av - bv
    x = float(np.clip(diff, 0, None).sum())
    y = float(np.clip(-diff, 0, None).sum())
    d_obs = (x + y) / max(1, n)
    d = max(d_min, d_obs)
    q1 = min(q_max, 0.5 + delta / (2 * d))
    llr = x * math.log(q1 / 0.5) + y * math.log((1 - q1) / 0.5)
    lo, hi = bounds(alpha, beta)
    mean = float(diff.mean()) if n else 0.0
    se = float(diff.std(ddof=1)) / math.sqrt(n) if n > 1 else float("inf")
    verdict = "H1" if llr >= hi else ("H0" if llr <= lo else "undecided")
    return {"n": n, "score_a": float(av.mean()) if n else None, "score_b": float(bv.mean()) if n else None,
            "wins_a": int((av >= 1).sum()), "wins_b": int((bv >= 1).sum()),
            "a_better": round(x, 6), "b_better": round(y, 6), "d": round(d_obs, 6), "diff": round(mean, 6),
            "ci95": [round(mean - 1.96 * se, 6), round(mean + 1.96 * se, 6)] if n > 1 else [None, None],
            "delta": delta, "alpha": alpha, "beta": beta, "q1": round(q1, 6), "llr": round(llr, 6),
            "bounds": [round(lo, 6), round(hi, 6)], "verdict": verdict}


def pair_scores(results_a: Sequence, results_b: Sequence) -> tuple[list[int], list[float], list[float]]:
    """(seeds, A's scores, B's scores) for the seeds both have results for, in A's order. A result is a
    `GameResult`: its score in multiplayer games, 1 for a win otherwise; an error scores 0. Multiplayer
    pairs must be in the same seat."""
    by_b = {r.seed: r for r in results_b}
    seeds, sa, sb = [], [], []
    for r in results_a:
        q = by_b.get(r.seed)
        if q is None:
            continue
        if r.players != q.players or (r.players > 1 and r.seat != q.seat):
            raise ValueError(f"seed {r.seed}: A played seat {r.seat} of {r.players}, B seat {q.seat} of {q.players}; "
                             "paired games must be in the same seat")
        seeds.append(r.seed)
        sa.append(_score(r))
        sb.append(_score(q))
    return seeds, sa, sb


def _score(r) -> float:
    if r.result < 0:
        return 0.0
    return float(r.score) if r.players > 1 else float(bool(r.win))


def describe(r: dict) -> str:
    """One line: n, both sides, the difference with its interval, the LLR against its bounds, the verdict."""
    lo, hi = r["ci95"]
    ci = "" if lo is None else f" [{lo:+.3f}, {hi:+.3f}]"
    return (f"n {r['n']}: A {r['score_a'] or 0:.3f}, B {r['score_b'] or 0:.3f}, diff {r['diff']:+.3f}{ci}; "
            f"A better on {r['a_better']:g}, B on {r['b_better']:g}; LLR {r['llr']:.3f} in "
            f"[{r['bounds'][0]:.3f}, {r['bounds'][1]:.3f}]: {VERDICTS[r['verdict']]}")
