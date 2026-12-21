"""Oracles: a command-line solver behind the record format, and tic-tac-toe solved in Python.

The record format (one JSON object per position) is what `games/*/src/bin/*-oracle.rs` print and
what docs/oracles.md specifies. Any solver or expert that prints it can be plugged in through
`CommandOracle`, whatever the game.
"""

from __future__ import annotations

import json
import subprocess
from functools import lru_cache
from pathlib import Path
from typing import Sequence

from .interface import Labelled, Position, Verdict

REPO_ROOT = Path(__file__).resolve().parents[2]


def labelled(record: dict) -> Labelled:
    """A record of the oracle format as a position and its verdict."""
    position = Position(
        game=record["game"],
        key=record["key"],
        legal=tuple(record["legal"]),
        ply=record.get("ply", 0),
        to_move=record.get("to_move", ""),
        split=record.get("split", "train"),
        seed=record.get("seed"),
    )
    if record.get("terminal"):
        raise ValueError(f"{position.game} {position.key!r}: the game is over, there is no decision")
    values = {str(k): float(v) for k, v in record["action_values"].items()}
    if set(values) != set(position.legal):
        raise ValueError(f"{position.game} {position.key!r}: action values do not match the legal moves")
    verdict = Verdict(
        value=float(record["value"]),
        action_values=values,
        wins=frozenset(record.get("wins", ())),
        allows_win=frozenset(record.get("allows_win", ())),
        exact=bool(record.get("exact", False)),
    )
    if verdict.value != max(values.values()):
        raise ValueError(f"{position.game} {position.key!r}: the position's value is not its best move's")
    return Labelled(position, verdict)


class CommandOracle:
    """An oracle that is a program: `COMMAND solve` reads keys on stdin and prints records, and
    `COMMAND positions --split S --seeds START:COUNT [options]` prints the probe positions."""

    def __init__(self, game: str, command: Sequence[str], exact: bool = True, position_args: Sequence[str] = ()):
        self.game = game
        self.exact = exact
        self.command = [str(REPO_ROOT / command[0]) if not Path(command[0]).is_absolute() else command[0], *command[1:]]
        self.position_args = list(position_args)

    def available(self) -> bool:
        return Path(self.command[0]).exists()

    def _run(self, args: Sequence[str], stdin: str = "") -> list[Labelled]:
        try:
            done = subprocess.run([*self.command, *args], input=stdin, capture_output=True, text=True)
        except FileNotFoundError:
            raise RuntimeError(f"{self.game} oracle is not built: {self.command[0]} (python3 -m benchmarks.oracles build)")
        if done.returncode:
            raise ValueError(f"{self.game} oracle: {done.stderr.strip() or 'failed'}")
        out = [labelled(json.loads(line)) for line in done.stdout.splitlines() if line.strip()]
        for item in out:
            if item.position.game != self.game:
                raise ValueError(f"oracle for {self.game} answered for {item.position.game}")
        return out

    def solve(self, keys: Sequence[str]) -> list[Labelled]:
        if not keys:
            return []
        out = self._run(["solve"], "".join(f"{key}\n" for key in keys))
        if [item.position.key for item in out] != list(keys):
            raise ValueError(f"{self.game} oracle answered {len(out)} of {len(keys)} positions")
        return out

    def held_out(self, split: str, start: int, count: int) -> list[Labelled]:
        return self._run(["positions", "--split", split, "--seeds", f"{start}:{count}", *self.position_args])


_LINES = ((0, 1, 2), (3, 4, 5), (6, 7, 8), (0, 3, 6), (1, 4, 7), (2, 5, 8), (0, 4, 8), (2, 4, 6))
_SYMMETRIES = (
    (0, 1, 2, 3, 4, 5, 6, 7, 8), (6, 3, 0, 7, 4, 1, 8, 5, 2), (8, 7, 6, 5, 4, 3, 2, 1, 0), (2, 5, 8, 1, 4, 7, 0, 3, 6),
    (2, 1, 0, 5, 4, 3, 8, 7, 6), (6, 7, 8, 3, 4, 5, 0, 1, 2), (0, 3, 6, 1, 4, 7, 2, 5, 8), (8, 5, 2, 7, 4, 1, 6, 3, 0),
)  # fmt: skip
_MASK = (1 << 64) - 1


def _mix(x: int) -> int:
    """splitmix64's finalizer, as in the Rust games."""
    x = (x + 0x9E3779B97F4A7C15) & _MASK
    x = ((x ^ (x >> 30)) * 0xBF58476D1CE4E5B9) & _MASK
    x = ((x ^ (x >> 27)) * 0x94D049BB133111EB) & _MASK
    return x ^ (x >> 31)


class TicTacToeOracle:
    """Tic-tac-toe solved by plain minimax, written independently of `games/tic_tac_toe` so each
    checks the other. Keys are nine cells row by row: `x`, `o`, `.`; x moves first.

    It cannot produce seeded probe positions (those come from the simulator's generator); use the
    command oracle for `held_out`.
    """

    game = "tic_tac_toe"
    exact = True

    @staticmethod
    def _won(cells: str, side: str) -> bool:
        return any(all(cells[i] == side for i in line) for line in _LINES)

    @staticmethod
    def _side(cells: str) -> str:
        return "x" if cells.count("x") == cells.count("o") else "o"

    @classmethod
    @lru_cache(maxsize=None)
    def _result(cls, cells: str) -> int:
        """1, 0, -1 for the side to move."""
        side = cls._side(cells)
        if cls._won(cells, "o" if side == "x" else "x"):
            return -1
        if "." not in cells:
            return 0
        return max(-cls._result(cells[:i] + side + cells[i + 1 :]) for i in range(9) if cells[i] == ".")

    @classmethod
    def check(cls, cells: str) -> None:
        x, o = cells.count("x"), cells.count("o")
        if len(cells) != 9 or set(cells) - set("xo.") or x - o not in (0, 1):
            raise ValueError(f"tic_tac_toe {cells!r}: not a position with x moving first")
        if (cls._won(cells, "x") and x == o) or (cls._won(cells, "o") and x != o) or (cls._won(cells, "x") and cls._won(cells, "o")):
            raise ValueError(f"tic_tac_toe {cells!r}: play went on after a win")

    @staticmethod
    def split(cells: str) -> str:
        if cells == "." * 9:
            return "train"
        code = min(int("".join(str(".xo".index(cells[s[i]])) for i in range(9)), 3) for s in _SYMMETRIES)
        return ("test", "test", "validation", "validation", "train", "train", "train", "train", "train", "train")[_mix(code) % 10]

    def solve(self, keys: Sequence[str]) -> list[Labelled]:
        out = []
        for cells in keys:
            self.check(cells)
            side = self._side(cells)
            other = "o" if side == "x" else "x"
            if self._won(cells, other) or "." not in cells:
                raise ValueError(f"tic_tac_toe {cells!r}: the game is over, there is no decision")
            values, wins, allows = {}, set(), set()
            for i in (i for i in range(9) if cells[i] == "."):
                after = cells[:i] + side + cells[i + 1 :]
                values[str(i)] = (1 - self._result(after)) / 2
                if self._won(after, side):
                    wins.add(str(i))
                elif any(self._won(after[:j] + other + after[j + 1 :], other) for j in range(9) if after[j] == "."):
                    allows.add(str(i))
            position = Position("tic_tac_toe", cells, tuple(values), 9 - cells.count("."), side, self.split(cells))
            out.append(Labelled(position, Verdict(max(values.values()), values, frozenset(wins), frozenset(allows), True)))
        return out

    def held_out(self, split: str, start: int, count: int) -> list[Labelled]:
        raise NotImplementedError("seeded probe positions come from the simulator: use the command oracle")
