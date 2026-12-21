"""Simple players for the harness itself: baselines and test doubles.

Real players are evaluated through `alphaarena eval` (see `arena.py`) or from a decision log.
"""

from __future__ import annotations

import random

from .interface import Decision, Labelled, Oracle, Position


class RandomPolicy:
    """Uniformly random legal moves; says every position is a coin flip."""

    name = "py:random"

    def __init__(self, seed: int = 0):
        self.seed = seed

    def decide(self, position: Position) -> Decision:
        rng = random.Random(f"{self.seed}:{position.game}:{position.key}")
        return Decision(rng.choice(position.legal), 0.5)


class FirstPolicy:
    """Always the first legal move, without a value estimate."""

    name = "py:first"

    def decide(self, position: Position) -> Decision:
        return Decision(position.legal[0])


class OraclePolicy:
    """Plays the oracle's best move and reports its value: the ceiling of every metric. With
    `error_rate` it plays a uniformly random move that often, for testing the metrics."""

    def __init__(self, oracle: Oracle, error_rate: float = 0.0, seed: int = 0):
        self.oracle, self.error_rate, self.seed = oracle, error_rate, seed
        self.name = "py:oracle" if not error_rate else f"py:oracle-noise-{error_rate}"
        self._known: dict[str, Labelled] = {}

    def prime(self, labelled: list[Labelled]) -> None:
        """Hands over verdicts already computed, so `decide` does not solve again."""
        self._known.update({item.position.key: item for item in labelled})

    def decide(self, position: Position) -> Decision:
        item = self._known.get(position.key) or self.oracle.solve([position.key])[0]
        verdict = item.verdict
        rng = random.Random(f"{self.seed}:{position.game}:{position.key}")
        if rng.random() < self.error_rate:
            return Decision(rng.choice(position.legal), verdict.value)
        best = [a for a in position.legal if verdict.action_values[a] == verdict.value]
        # Prefer a win in one, then a move that does not hand over a win in one.
        best.sort(key=lambda a: (a not in verdict.wins, a in verdict.allows_win))
        return Decision(best[0], verdict.value)


def builtin(name: str, oracle: Oracle) -> RandomPolicy | FirstPolicy | OraclePolicy:
    if name == "py:random":
        return RandomPolicy()
    if name == "py:first":
        return FirstPolicy()
    if name == "py:oracle":
        return OraclePolicy(oracle)
    if name.startswith("py:oracle-noise-"):
        return OraclePolicy(oracle, float(name.removeprefix("py:oracle-noise-")))
    raise ValueError(f"unknown built-in player {name} (py:random, py:first, py:oracle, py:oracle-noise-RATE)")
