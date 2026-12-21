"""The oracle evaluation interface: positions, an oracle's answer, a player's decision.

Everything here is game-agnostic. A game takes part by providing an `Oracle`; anything that picks
moves takes part by providing a `Policy` (or simply a file of decisions, see `grade` in the CLI).

Values are always the **score of the side to move**: 1 a win, 0.5 a draw, 0 a loss, the convention of
AlphaArena's outcome scores (docs/protocol.md section 5.2). Actions are labels (strings) that the
game chooses, such as a column `"4"`; `Position.legal` lists them in the order of the simulator's
action list, so an action index is an index into it.
"""

from __future__ import annotations

from dataclasses import dataclass, field
from typing import Protocol, Sequence, runtime_checkable

SPLITS = ("train", "validation", "test")


@dataclass(frozen=True)
class Position:
    """One decision point of a game, identified by a game-specific `key`."""

    game: str
    key: str
    legal: tuple[str, ...]
    ply: int = 0
    to_move: str = ""
    split: str = "train"
    seed: int | None = None  # the simulator seed whose probe game shows this position, if any


@dataclass(frozen=True)
class Verdict:
    """What an oracle says about a position.

    `exact` tells a solver (game-theoretic values) from an expert (a strong but fallible judge). With
    an expert the same metrics are computed and reported as agreement with the expert.
    """

    value: float
    action_values: dict[str, float]
    wins: frozenset[str] = frozenset()  # moves that win at once
    allows_win: frozenset[str] = frozenset()  # moves after which the opponent wins at once
    exact: bool = True

    @property
    def decisive(self) -> bool:
        """Some legal move gives the result away."""
        return any(v != self.value for v in self.action_values.values())

    @property
    def tactical(self) -> bool:
        """A tactical error is possible: a win in one exists, or a loss in one is avoidable."""
        return bool(self.wins) or (bool(self.allows_win) and len(self.allows_win) < len(self.action_values))


@dataclass(frozen=True)
class Decision:
    """A player's move in a position and, optionally, its estimate of the position's value
    (expected score of the side to move, in [0, 1])."""

    action: str
    value: float | None = None


@dataclass(frozen=True)
class Labelled:
    position: Position
    verdict: Verdict


@runtime_checkable
class Oracle(Protocol):
    """A solver or expert for one game."""

    game: str
    exact: bool

    def solve(self, keys: Sequence[str]) -> list[Labelled]:
        """The position and verdict for each key. Raises ValueError for a key that is not a legal,
        unfinished position."""
        ...

    def held_out(self, split: str, start: int, count: int) -> list[Labelled]:
        """The probe positions of seeds `start .. start+count-1` in `split`: the positions the
        game's simulator plays with setting `probe = split`."""
        ...


@runtime_checkable
class Policy(Protocol):
    """Anything that chooses a move."""

    name: str

    def decide(self, position: Position) -> Decision: ...


@dataclass
class Graded:
    """One decision compared with the oracle (`metrics.grade`)."""

    position: Position
    verdict: Verdict
    decision: Decision
    optimal: bool
    value_loss: float
    missed_win: bool
    allowed_loss: bool
    extra: dict = field(default_factory=dict)
