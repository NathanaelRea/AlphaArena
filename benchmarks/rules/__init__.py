"""Two-stage evaluation of first-seat balance under symmetric policies."""

import json
import math
from statistics import fmean

from benchmarks.league_history.stats import mean_ci


def scalar(text):
    try:
        value = json.loads(text)
    except json.JSONDecodeError:
        return text
    if (
        isinstance(value, (str, bool, int))
        or isinstance(value, float)
        and math.isfinite(value)
    ):
        return value
    raise ValueError("rule values must be finite scalar settings")


def index(report, seeds, player, rule, value):
    """Validate the actual native output before using a score or pairing a game."""
    opponent = report["opponent"]
    expected = player if player in ("reference", "random") else "model"
    if (
        report["player"] != expected
        or opponent["player"] != expected
        or opponent["label"] != player
    ):
        raise ValueError("expected the same player in every seat")
    if expected == "model":
        for key in ("checkpoint", "version", "ema", "greedy"):
            if report[key] != opponent[key]:
                raise ValueError(f"asymmetric model setting {key}")
    result = {}
    for row in report["games_detail"]:
        seed, scores = row["seed"], row["scores"]
        if (
            seed not in seeds
            or seed in result
            or row["error"]
            or row["seat"] != 0
            or row["opponent"] != player
        ):
            raise ValueError(f"unexpected, errored or duplicate game at seed {seed}")
        if row["settings"].get(rule) != scalar(value):
            raise ValueError(f"incorrect {rule} at seed {seed}")
        if (
            row["players"] < 2
            or len(scores) != row["players"]
            or not all(0 <= x <= 1 for x in scores)
            or not math.isclose(sum(scores), 1, abs_tol=1e-5)
        ):
            raise ValueError(f"need multiplayer scores summing to one at seed {seed}")
        result[seed] = row
    if len(result) != len(seeds) or len({r["players"] for r in result.values()}) != 1:
        raise ValueError("incomplete or variable-size panel")
    return [result[seed] for seed in seeds]


def grouped(values, size):
    return [fmean(values[i : i + size]) for i in range(0, len(values), size)]


def estimate(values, span=None):
    stats = mean_ci(values)
    if stats["se"] in (None, 0):
        stats["ci95"] = [None, None]
        if span is not None:
            half = span * math.sqrt(math.log(40) / (2 * len(values)))
            stats["ci95"] = [stats["mean"] - half, stats["mean"] + half]
            stats["interval"] = "bounded"
    return stats


def metrics(rows, size):
    seats = len(rows[0]["scores"])
    seat_scores = [fmean(r["scores"][seat] for r in rows) for seat in range(seats)]
    fair = 1 / seats
    return {
        "games": len(rows),
        "blocks": len(rows) // size,
        "seat_scores": seat_scores,
        "fair": fair,
        "first_advantage": seat_scores[0] - fair,
        "mean_steps": fmean(r["steps"] for r in rows),
        "first_wins": sum(r["scores"][0] == 1 for r in rows),
        "shared_outcomes": sum(max(r["scores"]) < 1 for r in rows),
    }


def compare(base, candidate, size, rule, direction):
    def fixed(row):
        return (
            row["seed"],
            row["players"],
            {k: v for k, v in row["settings"].items() if k != rule},
        )

    if list(map(fixed, base)) != list(map(fixed, candidate)):
        raise ValueError("mismatched seats, seeds or non-rule settings")
    fair = 1 / base[0]["players"]
    a, b = (grouped([r["scores"][0] for r in arm], size) for arm in (base, candidate))
    change = [y - x for x, y in zip(a, b, strict=True)]
    # When A > f, |B-f| < |A-f| iff A-B and A+B-2f are both positive.
    # The same two contrasts with reversed sign test a disadvantage at seat zero.
    movement = estimate([-direction * d for d in change], 2)
    remaining = estimate(
        [direction * (x + y - 2 * fair) for x, y in zip(a, b, strict=True)], 2
    )
    return {
        "first_score_change": estimate(change, 2),
        "absolute_gap_reduction": abs(fmean(a) - fair) - abs(fmean(b) - fair),
        "crossed_fair_share": (fmean(a) - fair) * (fmean(b) - fair) < 0,
        "directional_gain": movement,
        "overshoot_margin": remaining,
        "step_change": estimate(
            grouped(
                [y["steps"] - x["steps"] for x, y in zip(base, candidate, strict=True)],
                size,
            )
        ),
        "outcomes_changed": sum(
            x["scores"] != y["scores"] for x, y in zip(base, candidate, strict=True)
        ),
    }


def screen(base, arms):
    # Base wins ties. Preserve CLI order for tied improvements.
    best = base
    for name, arm in arms.items():
        if abs(arm["first_advantage"]) < abs(arms[best]["first_advantage"]) - 1e-12:
            best = name
    return best


def verdict(comparison):
    if comparison is None:
        return "no_screening_improvement"
    if (
        comparison["directional_gain"]["ci95"][0] > 0
        and comparison["overshoot_margin"]["ci95"][0] > 0
    ):
        return "confirmed_closer"
    return "inconclusive"
