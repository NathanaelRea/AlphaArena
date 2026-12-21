"""Grading decisions against an oracle and summarizing the grades.

Metrics (docs/oracles.md has the definitions and their reading):

- outcome-preserving move accuracy: the move keeps the position's result;
- value loss and blunder counts by transition (win to draw, win to loss, draw to loss);
- tactical errors: a missed win in one, an avoidable loss in one;
- value quality: how a player's value estimates compare with the true result.
"""

from __future__ import annotations

import math
from typing import Iterable, Sequence

from .interface import Decision, Graded, Labelled

_OUTCOMES = {1.0: "win", 0.5: "draw", 0.0: "loss"}


def grade(labelled: Labelled, decision: Decision) -> Graded:
    """Compares one decision with the oracle. Raises ValueError for an illegal action."""
    position, verdict = labelled.position, labelled.verdict
    if decision.action not in verdict.action_values:
        raise ValueError(f"{position.game} {position.key!r}: {decision.action!r} is not a legal action {position.legal}")
    if decision.value is not None and not (math.isfinite(decision.value) and 0.0 <= decision.value <= 1.0):
        raise ValueError(f"{position.game} {position.key!r}: value estimate {decision.value!r} is outside [0, 1]")
    result = verdict.action_values[decision.action]
    return Graded(
        position=position,
        verdict=verdict,
        decision=decision,
        optimal=result == verdict.value,
        value_loss=verdict.value - result,
        missed_win=bool(verdict.wins) and decision.action not in verdict.wins,
        allowed_loss=decision.action in verdict.allows_win and len(verdict.allows_win) < len(verdict.action_values),
    )


def wilson(successes: int, n: int, z: float = 1.959964) -> list[float | None]:
    """The 95% Wilson score interval of a proportion."""
    if n == 0:
        return [None, None]
    p = successes / n
    centre = p + z * z / (2 * n)
    spread = z * math.sqrt(p * (1 - p) / n + z * z / (4 * n * n))
    return [max(0.0, (centre - spread) / (1 + z * z / n)), min(1.0, (centre + spread) / (1 + z * z / n))]


def rate(successes: int, n: int) -> dict:
    return {"rate": successes / n if n else None, "count": successes, "of": n, "ci95": wilson(successes, n)}


def _outcome_class(estimate: float) -> str:
    """The result an estimate is nearest to (thirds of the score range)."""
    return "loss" if estimate < 1 / 3 else "win" if estimate > 2 / 3 else "draw"


def value_quality(pairs: Sequence[tuple[float, float]]) -> dict:
    """How value estimates compare with the oracle's position values, from (estimate, true value)
    pairs. Both are scores of the side to move in [0, 1]. Empty when there are no pairs."""
    n = len(pairs)
    if not n:
        return {"positions": 0}
    errors = [e - t for e, t in pairs]
    by_class: dict[str, list[float]] = {}
    for e, t in pairs:
        by_class.setdefault(_OUTCOMES.get(t, str(t)), []).append(e)
    mean_e, mean_t = sum(e for e, _ in pairs) / n, sum(t for _, t in pairs) / n
    var_e, var_t = sum((e - mean_e) ** 2 for e, _ in pairs), sum((t - mean_t) ** 2 for _, t in pairs)
    covariance = sum((e - mean_e) * (t - mean_t) for e, t in pairs)
    return {
        "positions": n,
        "mae": sum(abs(x) for x in errors) / n,
        "brier": sum(x * x for x in errors) / n,
        "bias": sum(errors) / n,
        "outcome_accuracy": rate(sum(_outcome_class(e) == _OUTCOMES.get(t) for e, t in pairs), n),
        "correlation": covariance / math.sqrt(var_e * var_t) if var_e > 0 and var_t > 0 else None,
        "mean_estimate_by_outcome": {k: sum(v) / len(v) for k, v in sorted(by_class.items())},
    }


def summarize(graded: Iterable[Graded]) -> dict:
    """The report for a set of graded decisions."""
    graded = list(graded)
    n = len(graded)
    decisive = [g for g in graded if g.verdict.decisive]
    tactical = [g for g in graded if g.verdict.tactical]
    with_win = [g for g in graded if g.verdict.wins]
    avoidable = [g for g in graded if g.verdict.allows_win and len(g.verdict.allows_win) < len(g.verdict.action_values)]
    transitions: dict[str, int] = {}
    by_outcome: dict[str, list[Graded]] = {}
    for g in graded:
        name = _OUTCOMES.get(g.verdict.value, str(g.verdict.value))
        by_outcome.setdefault(name, []).append(g)
        if not g.optimal:
            after = _OUTCOMES.get(g.verdict.action_values[g.decision.action], "?")
            transitions[f"{name}_to_{after}"] = transitions.get(f"{name}_to_{after}", 0) + 1
    return {
        "positions": n,
        "unique_positions": len({g.position.key for g in graded}),
        "exact": all(g.verdict.exact for g in graded),
        "outcome_preserving_accuracy": rate(sum(g.optimal for g in graded), n),
        "outcome_preserving_accuracy_decisive": rate(sum(g.optimal for g in decisive), len(decisive)),
        "mean_value_loss": sum(g.value_loss for g in graded) / n if n else None,
        "blunders": dict(sorted(transitions.items())),
        "accuracy_by_position_outcome": {k: rate(sum(g.optimal for g in v), len(v)) for k, v in sorted(by_outcome.items())},
        "tactical": {
            "positions": len(tactical),
            "error_rate": rate(sum(g.missed_win or g.allowed_loss for g in tactical), len(tactical)),
            "missed_win": rate(sum(g.missed_win for g in with_win), len(with_win)),
            "allowed_loss": rate(sum(g.allowed_loss for g in avoidable), len(avoidable)),
        },
        "value_quality": value_quality([(g.decision.value, g.verdict.value) for g in graded if g.decision.value is not None]),
    }
