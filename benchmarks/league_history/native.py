"""Thin wrapper over the native `alphaarena` CLI: eval, league, compare and checkpoint."""

from __future__ import annotations

import csv
import json
import os
import subprocess
from pathlib import Path
from typing import Any, Callable

from .manifest import REPO_ROOT

EVAL_DROP = ("games_detail", "assistance")  # bulky: the per-seed rows stay in the CSV


class NativeError(RuntimeError):
    pass


def default_binary(root: Path = REPO_ROOT) -> str:
    return os.environ.get("ALPHAARENA_BIN") or str(root / "alphaarena")


class Native:
    def __init__(
        self,
        binary: str | None = None,
        cwd: Path = REPO_ROOT,
        timeout: float | None = None,
        runner: Callable[..., Any] | None = None,
        log: Callable[[str], None] | None = None,
    ):
        self.binary = binary or default_binary(cwd)
        self.cwd = Path(cwd)
        self.timeout = timeout
        self.runner = runner
        self.log = log or (lambda _line: None)
        self.seconds = 0.0

    def available(self) -> bool:
        return Path(self.binary).is_file() and os.access(self.binary, os.X_OK)

    def run(self, argv: list[str]) -> str:
        command = [self.binary, *argv]
        self.log("$ " + " ".join(command))
        try:
            done = (self.runner or subprocess.run)(command, cwd=self.cwd, capture_output=True, text=True, timeout=self.timeout)
        except FileNotFoundError as error:
            raise NativeError(f"{self.binary} not found; run `make setup build`") from error
        except subprocess.TimeoutExpired as error:
            raise NativeError(f"timed out after {self.timeout}s: {' '.join(command)}") from error
        if done.returncode != 0:
            detail = (done.stderr or done.stdout or "").strip().splitlines()[-3:]
            raise NativeError(f"`{' '.join(command)}` exited {done.returncode}: {' | '.join(detail)}")
        return done.stdout

    @staticmethod
    def _common(sets: tuple[str, ...] | list[str], settings: tuple[str, ...] | list[str]) -> list[str]:
        argv: list[str] = []
        if settings:
            argv += ["--settings", *settings]
        for item in sets:
            argv += ["--set", item]
        return argv

    def eval(self, config: str, player: str, opponent: str | None, games: int, out_dir: Path,
             sets=(), settings=()) -> dict[str, Any]:  # fmt: skip
        """Score one player on the first `games` validation seeds. Writes eval.json and eval.csv."""
        out_dir.mkdir(parents=True, exist_ok=True)
        argv = ["eval", config, "--player", player, "--seeds", str(games), "--quiet",
                "--json", str(out_dir / "eval.json"), "--csv", str(out_dir / "eval.csv")]  # fmt: skip
        if opponent:
            argv += ["--opponent", opponent]
        self.run(argv + self._common(sets, settings))
        data = _read_json(out_dir / "eval.json")
        return {k: v for k, v in data.items() if k not in EVAL_DROP}

    def league(self, config: str, players: list[str], games: int, bootstrap: int, anchor: str, out_dir: Path,
               sets=(), settings=()) -> dict[str, Any]:  # fmt: skip
        argv = ["league", config, "--players", *players, "--games", str(games), "--bootstrap", str(bootstrap),
                "--anchor", anchor, "--per-run", "1", "--out", str(out_dir)]  # fmt: skip
        self.run(argv + self._common(sets, settings))
        return _read_json(out_dir / "league.json")

    def compare(self, config: str, a: str, b: str, opponent: str | None, seeds_file: Path, out_dir: Path,
                batch: int, delta: float, alpha: float, beta: float, sets=(), settings=()) -> dict[str, Any]:  # fmt: skip
        """Sequential paired test of A against B on the seeds in `seeds_file`."""
        count = len(json.loads(seeds_file.read_text()))
        argv = ["compare", config, "--a", a, "--b", b, "--seeds", str(seeds_file), "--out", str(out_dir), "--quiet"]
        if opponent:
            argv += ["--opponent", opponent]
        argv += self._common(sets, settings)
        for key, value in (("batch", batch), ("max_games", count), ("delta", delta), ("alpha", alpha), ("beta", beta)):
            argv += ["--set", f"sprt.{key}={value}"]
        self.run(argv)
        return _read_json(out_dir / "summary.json")

    def checkpoint_version(self, config: str, checkpoint: str, sets=()) -> int:
        out = self.run(["checkpoint", config, "--checkpoint", checkpoint] + self._common(sets, ()))
        try:
            return int(out.strip().splitlines()[-1])
        except (IndexError, ValueError) as error:
            raise NativeError(f"could not read the version of {checkpoint}") from error


def _read_json(path: Path) -> dict[str, Any]:
    try:
        return json.loads(path.read_text())
    except (OSError, json.JSONDecodeError) as error:
        raise NativeError(f"native command did not write {path}: {error}") from error


def read_scores(csv_path: Path) -> dict[int, dict[str, Any]]:
    """Per-seed rows of an `eval --csv` or `compare` a.csv/b.csv: {seed: {score, seat}}."""
    rows: dict[int, dict[str, Any]] = {}
    if not csv_path.is_file():
        return rows
    with csv_path.open(newline="") as handle:
        for row in csv.DictReader(handle):
            try:
                seed = int(row["seed"])
                score = float(row["score"]) if not row.get("error") else 0.0
            except (KeyError, ValueError):
                continue
            seat = row.get("seat", "")
            rows[seed] = {"score": score, "seat": int(seat) if seat.lstrip("-").isdigit() else 0}
    return rows
